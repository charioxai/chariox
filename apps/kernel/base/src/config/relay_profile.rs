use super::{
    persisted_daemon::update_persisted_daemon_config, CloudKernelRemoval, DaemonConfig,
    PersistedCloudRelayProfile,
};
use crate::error::DaemonError;

impl DaemonConfig {
    pub fn enrolled_cloud_kernel_id(&self) -> Option<&str> {
        self.cloud_relay
            .as_ref()
            .and_then(PersistedCloudRelayProfile::enrolled_kernel_id)
            .or(self.persisted_cloud_kernel_id.as_deref())
    }

    /// The account this kernel belongs to: the linked one, else the one that signed out last. Its
    /// Rooms stay usable here without Cloud. It names an owner and confers no Cloud authority,
    /// which needs the active profile. `None` on a kernel that was never linked.
    pub fn owner_user_id(&self) -> Option<&str> {
        self.cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.as_str())
            .or(self.signed_out_owner_user_id.as_deref())
    }

    pub fn persist_cloud_relay_token(
        &mut self,
        profile: PersistedCloudRelayProfile,
        token: String,
    ) -> Result<(), DaemonError> {
        let mut updated = self.clone();
        updated.relay_url = Some(profile.relay_url.clone());
        updated.relay_token = Some(token);
        updated.cloud_relay = Some(profile);
        updated.validate()?;
        updated.persist_kernel_cloud_state()?;
        *self = updated;
        Ok(())
    }

    pub fn persist_cloud_kernel_removal(
        &mut self,
        expected: &PersistedCloudRelayProfile,
        removal: CloudKernelRemoval,
    ) -> Result<bool, DaemonError> {
        let Some(profile) = self.cloud_relay.as_ref() else {
            return Ok(false);
        };
        if profile.kernel_unlinked
            || profile.kernel_removal() == Some(removal)
            || expected.kernel_credential.is_none()
            || profile.kernel_credential != expected.kernel_credential
            || profile.account_id != expected.account_id
            || profile.realm_id != expected.realm_id
            || profile.kernel_id != expected.kernel_id
        {
            return Ok(false);
        }
        let mut updated = self.clone();
        if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(self) {
            updated.relay_url = None;
            updated.relay_token = None;
        }
        let mut profile = profile.clone();
        profile.token_expires_at_ms = None;
        profile.kernel_removal_pending = removal == CloudKernelRemoval::Pending;
        profile.kernel_unlinked = removal == CloudKernelRemoval::Permanent;
        let retired_directory = if profile.kernel_unlinked {
            profile.kernel_credential = None;
            profile.machine_credential = None;
            profile.cloud_session_token = None;
            profile.cloud_session_expires_at_ms = None;
            updated.cloud_store_url = None;
            updated.clear_cloud_event_service_fields();
            Some(crate::transport::relay_discovery::authorization::cloud_directory_key(&profile))
        } else {
            None
        };
        updated.cloud_relay = Some(profile);
        updated.persist_kernel_cloud_state()?;
        if let Some(directory) = retired_directory.as_deref() {
            retire_shared_cloud_session(Some(directory))?;
        }
        *self = updated;
        Ok(true)
    }

    pub fn persist_relay_config(&self) -> Result<(), DaemonError> {
        if self.cloud_relay.is_some() {
            return self.persist_kernel_cloud_state();
        }
        if self.kernel_cloud_state_exists() {
            // An explicit relay override suppresses the in-memory Cloud profile.
            // Transport configuration is not an enrollment unlink operation.
            let mut retained = self.clone();
            retained.try_load_kernel_cloud_state(false)?;
            retained.relay_url = self.relay_url.clone();
            retained.relay_token = self.relay_token.clone();
            return retained.persist_kernel_cloud_state();
        }
        update_persisted_daemon_config("persist relay config", |persisted| {
            persisted.relay_url = self.relay_url.clone();
            persisted.relay_token = self.relay_token.clone();
            persisted.managed_slice_relay_recovery_token =
                self.managed_slice_relay_recovery_token.clone();
            persisted.managed_slice_relay_owner_public_key =
                self.managed_slice_relay_owner_public_key.clone();
            Ok(())
        })
    }

    pub fn persist_cloud_store_url(
        &mut self,
        expected: &PersistedCloudRelayProfile,
        store_url: Option<String>,
    ) -> Result<bool, DaemonError> {
        let Some(current) = self.cloud_relay.as_ref() else {
            return Ok(false);
        };
        if current.kernel_unlinked
            || !crate::runtime::projection::same_cloud_enrollment(current, expected)
            || !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(self)
        {
            return Ok(false);
        }
        let normalized = match store_url {
            Some(raw) => Some(crate::config::store::parse_cloud_store_url(&raw)?),
            None => None,
        };
        if self.cloud_store_url == normalized {
            return Ok(false);
        }
        let mut updated = self.clone();
        updated.cloud_store_url = normalized;
        updated.persist_kernel_cloud_state()?;
        *self = updated;
        Ok(true)
    }

    pub fn persist_cloud_event_service(
        &mut self,
        expected: &PersistedCloudRelayProfile,
        pair: &crate::config::event_service::CloudEventServicePair,
    ) -> Result<bool, DaemonError> {
        let Some(current) = self.cloud_relay.as_ref() else {
            return Ok(false);
        };
        if current.kernel_unlinked
            || !crate::runtime::projection::same_cloud_enrollment(current, expected)
            || !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(self)
        {
            return Ok(false);
        }
        let validated = crate::config::event_service::parse_cloud_event_service_pair(
            &pair.delivery_url,
            &pair.registry_url,
        )?;
        let api_url = Some(current.api_url.clone());
        let delivery = Some(validated.delivery_url);
        let registry = Some(validated.registry_url);
        if self.cloud_event_service_api_url == api_url
            && self.cloud_event_delivery_url == delivery
            && self.cloud_event_registry_url == registry
        {
            return Ok(false);
        }
        let mut updated = self.clone();
        updated.cloud_event_service_api_url = api_url;
        updated.cloud_event_delivery_url = delivery.clone();
        updated.cloud_event_registry_url = registry.clone();
        if !updated.event_service_env_override {
            updated.event_delivery_url = delivery;
            updated.event_registry_url = registry;
        }
        updated.persist_kernel_cloud_state()?;
        *self = updated;
        Ok(true)
    }

    fn with_cloud_relay_profile(&self, profile: Option<PersistedCloudRelayProfile>) -> Self {
        let mut updated = self.clone();
        updated.signed_out_owner_user_id = None;
        if profile.is_none() {
            updated.signed_out_owner_user_id = self.owner_user_id().map(str::to_owned);
            if let Some(kernel_id) = updated.enrolled_cloud_kernel_id() {
                updated.former_cloud_kernel_id = Some(kernel_id.to_owned());
            }
            updated.cloud_store_url = None;
            updated.clear_cloud_event_service_fields();
            if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(self) {
                updated.relay_url = None;
                updated.relay_token = None;
            }
        }
        let next_profile = profile.map(PersistedCloudRelayProfile::canonicalized);
        if next_profile.as_ref().map(|p| p.api_url.as_str())
            != updated.cloud_relay.as_ref().map(|p| p.api_url.as_str())
        {
            updated.cloud_store_url = None;
            updated.clear_cloud_event_service_fields();
        }
        updated.cloud_relay = next_profile;
        updated.persisted_cloud_kernel_id = updated
            .cloud_relay
            .as_ref()
            .and_then(PersistedCloudRelayProfile::enrolled_kernel_id)
            .map(str::to_owned);
        updated
    }

    pub fn persist_cloud_relay_profile(
        &mut self,
        profile: Option<PersistedCloudRelayProfile>,
    ) -> Result<(), DaemonError> {
        let updated = self.with_cloud_relay_profile(profile);
        updated.validate()?;
        let retired_directory =
            retired_cloud_directory(self.cloud_relay.as_ref(), updated.cloud_relay.as_ref());
        updated.persist_kernel_cloud_state()?;
        retire_shared_cloud_session(retired_directory.as_deref())?;
        *self = updated;
        Ok(())
    }

    pub fn persist_relay_with_cloud_profile(
        &mut self,
        relay_url: Option<String>,
        relay_token: Option<String>,
        profile: Option<PersistedCloudRelayProfile>,
    ) -> Result<(), DaemonError> {
        let mut updated = self.with_cloud_relay_profile(profile);
        updated.relay_url = relay_url
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        updated.relay_token = relay_token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        updated.validate()?;
        let retired_directory =
            retired_cloud_directory(self.cloud_relay.as_ref(), updated.cloud_relay.as_ref());
        updated.persist_kernel_cloud_state()?;
        retire_shared_cloud_session(retired_directory.as_deref())?;
        *self = updated;
        Ok(())
    }
}

fn retired_cloud_directory(
    previous: Option<&PersistedCloudRelayProfile>,
    next: Option<&PersistedCloudRelayProfile>,
) -> Option<String> {
    let previous =
        previous.map(crate::transport::relay_discovery::authorization::cloud_directory_key)?;
    let next = next.map(crate::transport::relay_discovery::authorization::cloud_directory_key);
    (next.as_deref() != Some(previous.as_str())).then_some(previous)
}

fn retire_shared_cloud_session(retired_directory: Option<&str>) -> Result<(), DaemonError> {
    // Keep a predecessor machine credential only as a pinned migration source
    // for existing sibling kernels; never retain the human Cloud session or
    // machine names/directory addresses from a Cloud directory we signed out of.
    update_persisted_daemon_config("retire shared Cloud session", |persisted| {
        if let Some(legacy) = persisted.cloud_relay.as_mut() {
            legacy.cloud_session_token = None;
            legacy.cloud_session_expires_at_ms = None;
            legacy.client_id = None;
            legacy.kernel_credential = None;
            legacy.kernel_id = None;
        }
        persisted.relay_token = None;
        if let Some(directory) = retired_directory {
            persisted
                .machines
                .retain(|entry| entry.directory.as_deref() != Some(directory));
        }
        Ok(())
    })?;
    if let Some(directory) = retired_directory {
        crate::transport::relay_discovery::authorization::clear_cached_cloud_directory(directory);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persist_cloud_relay_profile_validates_before_mutating_or_persisting() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = crate::test_support::TestTempDir::new("relay-profile-validate-first");
        std::env::set_var("CHARIOX_HOME", root.path());
        std::env::set_var(crate::provider::DEV_STUB_ENV, "1");

        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        let before = config.clone();

        let err = config
            .persist_cloud_relay_profile(Some(PersistedCloudRelayProfile {
                api_url: "https://cloud.example.test".into(),
                relay_url: "wss://relay.example.test".into(),
                account_id: "account-1".into(),
                user_id: "user-1".into(),
                realm_id: "realm-1".into(),
                kernel_id: Some(config.daemon_id.clone()),
                kernel_credential: Some("synthetic-kernel-credential".into()),
                ..Default::default()
            }))
            .expect_err("hosted cloud profile must be rejected when dev-stub is enabled");

        assert!(
            matches!(
                err,
                DaemonError::InvalidConfig {
                    field: crate::provider::DEV_STUB_ENV,
                    ..
                }
            ),
            "expected InvalidConfig for DEV_STUB_ENV, got {err:?}"
        );
        assert!(err
            .to_string()
            .contains("dev-stub is restricted to private development kernels"));
        assert_eq!(config.cloud_relay, before.cloud_relay);
        assert_eq!(
            config.persisted_cloud_kernel_id,
            before.persisted_cloud_kernel_id
        );
        assert_eq!(config.former_cloud_kernel_id, before.former_cloud_kernel_id);
        assert!(
            !config.kernel_cloud_state_exists(),
            "cloud-relay.json must not be created when validation fails"
        );
        assert!(
            !root.join("daemon/config.json").exists(),
            "daemon/config.json must not be created when validation fails"
        );
    }

    #[test]
    fn row_1575_clearing_cloud_profile_drops_cloud_relay_token_and_directory_machines() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = crate::test_support::TestTempDir::new("row1575-clear-cloud-state");
        std::env::set_var("CHARIOX_HOME", root.path());

        let profile = PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "acct-1575".into(),
            user_id: "user-1575".into(),
            realm_id: "realm-1575".into(),
            kernel_id: Some("kernel-1575".into()),
            kernel_credential: Some("synthetic-kernel-grant".into()),
            ..Default::default()
        };
        let directory =
            crate::transport::relay_discovery::authorization::cloud_directory_key(&profile);

        let mut config = DaemonConfig::new("kernel-1575", "machine-1575", "fixture");
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config
            .persist_cloud_relay_token(profile, "synthetic-five-minute-relay-token".into())
            .unwrap();

        DaemonConfig::update_machine_registry(|machines| {
            machines.push(super::super::PersistedMachineRegistration {
                machine_id: "cloud-mac-1".into(),
                display_name: Some("Studio Mac".into()),
                directory: Some(directory.clone()),
                approved: true,
                last_seen_ms: 1_000,
                ..Default::default()
            });
            machines.push(super::super::PersistedMachineRegistration {
                machine_id: "private-box-1".into(),
                display_name: Some("Private Box".into()),
                directory: None,
                public_key_thumbprint: Some("a".repeat(64)),
                paired_at_ms: Some(1_000),
                approved: true,
                last_seen_ms: 1_000,
            });
        })
        .unwrap();

        config.persist_cloud_relay_profile(None).unwrap();

        assert_eq!(config.cloud_relay, None);
        assert_eq!(config.relay_url, None);
        assert_eq!(config.relay_token, None);

        let mut reloaded = DaemonConfig::new("kernel-1575", "machine-1575", "fixture");
        reloaded.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        reloaded.try_load_kernel_cloud_state(false).unwrap();
        assert_eq!(reloaded.cloud_relay, None);
        assert_eq!(reloaded.relay_url, None);
        assert_eq!(reloaded.relay_token, None);

        let remaining = DaemonConfig::machine_registry_entries();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].machine_id, "private-box-1");
        assert_eq!(remaining[0].directory, None);
        let raw_config = std::fs::read_to_string(root.join("daemon/config.json")).unwrap();
        assert!(!raw_config.contains("Studio Mac"));
        assert!(!raw_config.contains(&directory));
        let raw_cloud = std::fs::read_to_string(root.join("kernel/cloud-relay.json")).unwrap();
        assert!(!raw_cloud.contains("synthetic-five-minute-relay-token"));
    }
}
