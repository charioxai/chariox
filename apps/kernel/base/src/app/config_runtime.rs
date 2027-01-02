// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

mod enrollment;
pub mod joined_accounts;
use crate::app::DaemonApp;
use crate::error::DaemonError;

impl DaemonApp {
    pub fn persist_cloud_relay_token(
        &mut self,
        profile: crate::config::PersistedCloudRelayProfile,
        token: String,
    ) -> Result<(), DaemonError> {
        self.config.persist_cloud_relay_token(profile, token)?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub fn persist_cloud_store_url(
        &mut self,
        expected: &crate::config::PersistedCloudRelayProfile,
        store_url: Option<String>,
    ) -> Result<(), DaemonError> {
        if self.config.persist_cloud_store_url(expected, store_url)? {
            self.config_projection.update(self.config.clone());
        }
        Ok(())
    }

    pub fn persist_cloud_event_service(
        &mut self,
        expected: &crate::config::PersistedCloudRelayProfile,
        pair: &crate::config::event_service::CloudEventServicePair,
    ) -> Result<(), DaemonError> {
        if self.config.persist_cloud_event_service(expected, pair)? {
            self.config_projection.update(self.config.clone());
        }
        Ok(())
    }

    pub fn mark_cloud_kernel_removal(
        &mut self,
        expected: &crate::config::PersistedCloudRelayProfile,
        removal: crate::config::CloudKernelRemoval,
    ) -> Result<bool, DaemonError> {
        if self
            .config
            .persist_cloud_kernel_removal(expected, removal)?
        {
            self.config_projection.update(self.config.clone());
            if removal == crate::config::CloudKernelRemoval::Permanent {
                self.refresh_inventory_after_cloud_directory_retirement();
            }
            let sessions = self.sessions.read().list_all_sessions();
            for session in sessions {
                if session.host_daemon_id() == self.config.daemon_id
                    && session.owner_user_id() == expected.user_id
                {
                    self.record_error_notice(
                        session.id(),
                        None,
                        self.attachments.list_session_attachment_ids(session.id()),
                        crate::runtime::cloud_relay_control::cloud_kernel_removal_message(removal),
                    );
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub fn configure_relay(
        &mut self,
        relay_url: Option<String>,
        relay_token: Option<String>,
    ) -> Result<(), DaemonError> {
        let mut updated = self.config.clone();
        updated.relay_url = relay_url
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        updated.relay_token = relay_token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        updated.validate()?;
        updated.persist_relay_config()?;
        self.config = updated;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub fn set_machine_name(&mut self, name: Option<&str>) -> Result<(), DaemonError> {
        self.config.set_chosen_machine_name(name)?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub fn configure_managed_slice_relay(
        &mut self,
        relay_url: String,
        relay_token: String,
        recovery_token: String,
        owner_public_key: String,
    ) -> Result<(), DaemonError> {
        let mut updated = self.config.clone();
        updated.relay_url = Some(relay_url);
        updated.relay_token = Some(relay_token);
        updated.managed_slice_relay_recovery_token = Some(recovery_token);
        updated.managed_slice_relay_owner_public_key = Some(owner_public_key);
        updated.validate()?;
        updated.persist_relay_config()?;
        self.config = updated;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub fn persist_cloud_relay_profile(
        &mut self,
        profile: Option<crate::config::PersistedCloudRelayProfile>,
    ) -> Result<(), DaemonError> {
        let previous_directory = self
            .config
            .cloud_relay
            .as_ref()
            .map(crate::transport::relay_discovery::authorization::cloud_directory_key);
        let previous_owner = self.config.cloud_relay.as_ref().map(|p| p.user_id.clone());
        self.config.persist_cloud_relay_profile(profile)?;
        self.enroll_existing_local_state()?;
        self.config_projection.update(self.config.clone());
        let next_directory = self
            .config
            .cloud_relay
            .as_ref()
            .map(crate::transport::relay_discovery::authorization::cloud_directory_key);
        let next_owner = self.config.cloud_relay.as_ref().map(|p| p.user_id.clone());
        if previous_directory.is_some()
            && (previous_directory != next_directory || previous_owner != next_owner)
        {
            self.refresh_inventory_after_cloud_directory_retirement();
        }
        Ok(())
    }

    pub fn configure_relay_with_cloud_profile(
        &mut self,
        relay_url: Option<String>,
        relay_token: Option<String>,
        profile: Option<crate::config::PersistedCloudRelayProfile>,
    ) -> Result<(), DaemonError> {
        let previous_directory = self
            .config
            .cloud_relay
            .as_ref()
            .map(crate::transport::relay_discovery::authorization::cloud_directory_key);
        let previous_owner = self.config.cloud_relay.as_ref().map(|p| p.user_id.clone());
        self.config
            .persist_relay_with_cloud_profile(relay_url, relay_token, profile)?;
        self.enroll_existing_local_state()?;
        self.config_projection.update(self.config.clone());
        let next_directory = self
            .config
            .cloud_relay
            .as_ref()
            .map(crate::transport::relay_discovery::authorization::cloud_directory_key);
        let next_owner = self.config.cloud_relay.as_ref().map(|p| p.user_id.clone());
        if previous_directory.is_some()
            && (previous_directory != next_directory || previous_owner != next_owner)
        {
            self.refresh_inventory_after_cloud_directory_retirement();
        }
        Ok(())
    }

    fn refresh_inventory_after_cloud_directory_retirement(&self) {
        let projection = self.remote_relay_inventory_projection_store();
        if let Err(error) = crate::boundary_helpers::retire_cloud_directory_machines(
            &self.config.host_machine_id,
            &projection,
        ) {
            crate::logging::warn_with_fields(
                "kernel",
                "failed to retire Cloud directory machines from projection",
                serde_json::json!({ "error": error.to_string() }),
            );
            projection.kernel_presence_feed().retire_cloud_directory();
        }
        if let Err(error) = self.durable_state.notify(
            crate::durable_state::workflow_notifications::NotificationOperation::ClearKernelPresence {
                only_if_owner_differs_from: None,
            },
        ) {
            crate::logging::warn_with_fields(
                "kernel",
                "failed to clear workflow notification kernel presence after Cloud directory retirement",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }

    pub fn apply_no_ask_settings(
        &mut self,
        changes: Vec<(&'static str, Option<String>)>,
        owned_projection: &crate::runtime::projection::DaemonConfigProjectionStore,
    ) -> Result<crate::config::PrivateFilePublication, DaemonError> {
        let publication = self.config.apply_no_ask_settings(changes)?;
        let shared = self.config_projection.is_same_store_as(owned_projection);
        self.config_projection.update(self.config.clone());
        if !shared {
            // The caller still holds the app lock: a newer owner edit cannot be replayed over.
            owned_projection.update(self.config.clone());
        }
        Ok(publication)
    }

    #[cfg(all(any(test, feature = "test-support"), unix))]
    pub fn test_fail_no_ask_directory_sync(&mut self) {
        self.config.test_no_ask_directory_sync_error = true;
    }

    pub fn set_user_config_value(
        &mut self,
        path: impl AsRef<str>,
        value: impl Into<String>,
    ) -> Result<(), DaemonError> {
        let path = path.as_ref().trim().to_string();
        self.config.set_user_config_value(&path, value)?;
        crate::runtime::process_resources::configure(
            self.config.user_config.kernel.resource_protection,
        );
        if path == "history.operational.enabled" {
            self.operational_history
                .set_capture_enabled(self.config.user_config.history.operational.enabled);
        }
        self.config_projection.update(self.config.clone());
        if path.starts_with("providers.") {
            self.invalidate_provider_catalog_cache();
        }
        Ok(())
    }

    pub fn unset_user_config_value(&mut self, path: impl AsRef<str>) -> Result<(), DaemonError> {
        let path = path.as_ref().trim().to_string();
        self.config.unset_user_config_value(&path)?;
        crate::runtime::process_resources::configure(
            self.config.user_config.kernel.resource_protection,
        );
        if path == "history.operational.enabled" {
            self.operational_history
                .set_capture_enabled(self.config.user_config.history.operational.enabled);
        }
        self.config_projection.update(self.config.clone());
        if path.starts_with("providers.") {
            self.invalidate_provider_catalog_cache();
        }
        Ok(())
    }
}
