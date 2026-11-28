mod enrollment;
use crate::app::DaemonApp;
use crate::error::DaemonError;

impl DaemonApp {
    pub(crate) fn persist_cloud_relay_token(
        &mut self,
        profile: crate::config::PersistedCloudRelayProfile,
        token: String,
    ) -> Result<(), DaemonError> {
        self.config.persist_cloud_relay_token(profile, token)?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub(crate) fn mark_cloud_kernel_removal(
        &mut self,
        expected: &crate::config::PersistedCloudRelayProfile,
        removal: crate::config::CloudKernelRemoval,
    ) -> Result<(), DaemonError> {
        if self
            .config
            .persist_cloud_kernel_removal(expected, removal)?
        {
            self.config_projection.update(self.config.clone());
            let sessions = self.sessions.read().list_all_sessions();
            for session in sessions {
                if session.host_daemon_id() == self.config.daemon_id
                    && session.owner_user_id() == expected.user_id
                {
                    self.record_notice(
                        session.id(),
                        None,
                        self.attachments.list_session_attachment_ids(session.id()),
                        crate::runtime::cloud_relay_control::cloud_kernel_removal_message(removal),
                    );
                }
            }
        }
        Ok(())
    }

    pub(crate) fn configure_relay(
        &mut self,
        relay_url: Option<String>,
        relay_token: Option<String>,
    ) -> Result<(), DaemonError> {
        self.config.relay_url = relay_url
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.config.relay_token = relay_token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.config.validate()?;
        self.config.persist_relay_config()?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub(crate) fn configure_managed_slice_relay(
        &mut self,
        relay_url: String,
        relay_token: String,
        recovery_token: String,
        owner_public_key: String,
    ) -> Result<(), DaemonError> {
        self.config.relay_url = Some(relay_url);
        self.config.relay_token = Some(relay_token);
        self.config.managed_slice_relay_recovery_token = Some(recovery_token);
        self.config.managed_slice_relay_owner_public_key = Some(owner_public_key);
        self.config.validate()?;
        self.config.persist_relay_config()?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub(crate) fn persist_cloud_relay_profile(
        &mut self,
        profile: Option<crate::config::PersistedCloudRelayProfile>,
    ) -> Result<(), DaemonError> {
        self.config.persist_cloud_relay_profile(profile)?;
        self.enroll_existing_local_state()?;
        self.config_projection.update(self.config.clone());
        Ok(())
    }

    pub(crate) fn apply_no_ask_settings(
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

    #[cfg(all(test, unix))]
    pub(crate) fn test_fail_no_ask_directory_sync(&mut self) {
        self.config.test_no_ask_directory_sync_error = true;
    }

    pub(crate) fn set_user_config_value(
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

    pub(crate) fn unset_user_config_value(
        &mut self,
        path: impl AsRef<str>,
    ) -> Result<(), DaemonError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_room_defaults_announce_config_changes() {
        let mut config = crate::config::DaemonConfig::for_tests();
        let root = crate::test_temp_dir::TestTempDir::new("new-room-defaults");
        config.user_config_path = root.join("config.toml");
        let mut app = DaemonApp::bootstrap(config).unwrap();
        for (path, value) in [
            ("providers.default", "claude"),
            ("providers.model", "claude-haiku-5-5"),
            ("providers.effort", "low"),
        ] {
            let before = app.provider_catalog_projection.change_sequence();
            app.set_user_config_value(path, value).unwrap();
            assert!(
                app.provider_catalog_projection.change_sequence() > before,
                "{path} must reach every client's launch defaults"
            );
            let before = app.provider_catalog_projection.change_sequence();
            app.unset_user_config_value(path).unwrap();
            assert!(
                app.provider_catalog_projection.change_sequence() > before,
                "unsetting {path} must reach every client too"
            );
        }
    }
}
