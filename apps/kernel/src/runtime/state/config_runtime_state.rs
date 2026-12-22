use super::*;

impl KernelRuntimeState {
    pub(crate) async fn mark_cloud_kernel_removal(
        &self,
        profile: crate::config::PersistedCloudRelayProfile,
        removal: crate::config::CloudKernelRemoval,
    ) -> Result<(), DaemonError> {
        let applied = self
            .with_app_side_effect(move |app| app.mark_cloud_kernel_removal(&profile, removal))
            .await?;
        if applied && removal == crate::config::CloudKernelRemoval::Permanent {
            self.purge_kernel_browser_profiles(
                crate::runtime::cloud_relay_control::CLOUD_KERNEL_UNLINKED_MESSAGE,
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn finish_cloud_relay_renewal(
        &self,
        expected: crate::config::PersistedCloudRelayProfile,
        renewal: Option<(crate::config::PersistedCloudRelayProfile, String)>,
    ) -> Result<(), DaemonError> {
        self.with_authorized_app_side_effect(move |app| {
            // A renewal installed in the projection may have failed its own save, so the app's
            // profile can carry an older expiry than the `expected` one: same enrollment is enough.
            let current = app.config().cloud_relay.clone();
            // The projection knows the unsaved chain: a save it no longer tracks was overtaken by
            // a newer save or a decision; one it tracks is judged against the chain's baseline,
            // which an earlier renewal's save may have moved since this renewal was requested.
            let removal_baseline = match &renewal {
                Some((_, token)) => match app.config_projection_store().renewal_save(token) {
                    crate::runtime::projection::RenewalSave::Superseded => return Ok(()),
                    crate::runtime::projection::RenewalSave::Unsaved {
                        base_removal_pending,
                    } => base_removal_pending,
                    crate::runtime::projection::RenewalSave::Untracked => {
                        expected.kernel_removal_pending
                    }
                },
                None => expected.kernel_removal_pending,
            };
            let expected_matches = match (&renewal, &current) {
                // A removal recorded after the renewal was requested is not undone by its save.
                (Some(_), Some(current)) => {
                    crate::runtime::projection::same_cloud_enrollment(current, &expected)
                        && current.kernel_removal_pending == removal_baseline
                }
                _ => current.as_ref() == Some(&expected),
            };
            if expected_matches
                && crate::runtime::cloud_relay_control::cloud_relay_transport_selected(app.config())
            {
                match renewal {
                    // Saves run concurrently: an older renewal never replaces a newer one.
                    Some((updated, _))
                        if current.as_ref().is_some_and(|current| {
                            current.token_expires_at_ms > updated.token_expires_at_ms
                        }) => {}
                    Some((updated, token)) => {
                        app.persist_cloud_relay_token(updated, token)?;
                    }
                    None => app.persist_cloud_relay_profile(None)?,
                }
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn connect_cloud_relay(
        &self,
        expected: crate::config::PersistedCloudRelayProfile,
        profile: crate::config::PersistedCloudRelayProfile,
        token: String,
    ) -> Result<crate::config::PersistedCloudRelayProfile, DaemonError> {
        self.with_authorized_app_side_effect(move |app| {
            // Pairing also starts an automatic connection. It can change the expiry
            // while this request is in flight, but a removal must still win.
            let matches = |current: &crate::config::PersistedCloudRelayProfile| {
                crate::runtime::projection::same_cloud_enrollment(current, &expected)
                    && current.kernel_removal_pending == expected.kernel_removal_pending
            };
            let current = app.config().cloud_relay.as_ref();
            if !current.is_some_and(matches) {
                if let Some(removal) = current.and_then(|profile| profile.kernel_removal()) {
                    return Err(
                        crate::runtime::cloud_relay_control::cloud_kernel_removal_error(
                            "connect Cloud relay",
                            removal,
                        ),
                    );
                }
                return Err(DaemonError::LocalTransport {
                    operation: "connect Cloud relay",
                    message: "Cloud enrollment changed during connection. Try connecting again."
                        .into(),
                });
            }
            // The connector may already be using a newer renewal whose save is queued.
            // Persist and report the same token expiry, even if this response arrived last.
            let active = app.config_projection_store().snapshot();
            let (profile, token) = match (active.cloud_relay, active.relay_token) {
                (Some(newer), Some(token))
                    if matches(&newer)
                        && active.relay_url.as_deref() == Some(newer.relay_url.as_str())
                        && newer.token_expires_at_ms > expected.token_expires_at_ms
                        && newer.token_expires_at_ms > profile.token_expires_at_ms =>
                {
                    (newer, token)
                }
                _ => (profile, token),
            };
            app.persist_cloud_relay_token(profile.clone(), token)?;
            app.invalidate_provider_catalog_cache();
            Ok(profile)
        })
        .await
    }

    pub(crate) async fn persist_cloud_store_url(
        &self,
        expected: crate::config::PersistedCloudRelayProfile,
        store_url: Option<String>,
    ) -> Result<(), DaemonError> {
        self.with_authorized_app_side_effect(move |app| {
            app.persist_cloud_store_url(&expected, store_url)
        })
        .await
    }

    pub(crate) async fn set_user_config_value(
        &self,
        path: String,
        value: String,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        if let Some(no_ask_path) = crate::config::no_ask_setting_path(&path) {
            let projection = self.owned.config_projection.clone();
            let (config, publication) = self
                .with_authorized_app_side_effect(move |app| {
                    let publication =
                        app.apply_no_ask_settings(vec![(no_ask_path, Some(value))], &projection)?;
                    Ok((app.config().clone(), publication))
                })
                .await?;
            crate::config::finish_no_ask_publication(publication)?;
            return Ok(config);
        }
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.set_user_config_value(path, value)?;
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    pub(crate) async fn unset_user_config_value(
        &self,
        path: String,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        if let Some(no_ask_path) = crate::config::no_ask_setting_path(&path) {
            let projection = self.owned.config_projection.clone();
            let (config, publication) = self
                .with_authorized_app_side_effect(move |app| {
                    let publication =
                        app.apply_no_ask_settings(vec![(no_ask_path, None)], &projection)?;
                    Ok((app.config().clone(), publication))
                })
                .await?;
            crate::config::finish_no_ask_publication(publication)?;
            return Ok(config);
        }
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.unset_user_config_value(path)?;
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    pub(crate) async fn configure_relay(
        &self,
        relay_url: Option<String>,
        relay_token: Option<String>,
        invalidate_provider_catalog: bool,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.configure_relay(relay_url, relay_token)?;
            if invalidate_provider_catalog {
                app.invalidate_provider_catalog_cache();
            }
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    /// The kernels of one computer share the name; this one's projection is refreshed here and
    /// the others read it on their next check-in.
    pub(crate) async fn set_machine_name(
        &self,
        name: Option<String>,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.set_machine_name(name.as_deref())?;
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    pub(crate) async fn configure_managed_slice_relay(
        &self,
        relay_url: String,
        relay_token: String,
        recovery_token: String,
        owner_public_key: String,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.configure_managed_slice_relay(
                relay_url,
                relay_token,
                recovery_token,
                owner_public_key,
            )?;
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    pub(crate) async fn persist_cloud_relay_profile(
        &self,
        profile: Option<crate::config::PersistedCloudRelayProfile>,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.persist_cloud_relay_profile(profile)?;
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }

    pub(crate) async fn configure_relay_with_cloud_profile(
        &self,
        relay_url: Option<String>,
        relay_token: Option<String>,
        profile: Option<crate::config::PersistedCloudRelayProfile>,
        invalidate_provider_catalog: bool,
    ) -> Result<crate::config::DaemonConfig, DaemonError> {
        let projection = self.owned.config_projection.clone();
        self.with_authorized_app_side_effect(move |app| {
            app.configure_relay_with_cloud_profile(relay_url, relay_token, profile)?;
            if invalidate_provider_catalog {
                app.invalidate_provider_catalog_cache();
            }
            let config = app.config().clone();
            if !app.config_projection_store().is_same_store_as(&projection) {
                projection.update(config.clone());
            }
            Ok(config)
        })
        .await
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn require_linked_workflow_owner(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let config = self.config_projection.snapshot();
        if let Some(profile) = config.cloud_relay {
            if let Some(removal) = profile.kernel_removal().filter(|_| {
                self.session_store
                    .read()
                    .session_owner_user_id(session_id)
                    .as_deref()
                    == Some(profile.user_id.as_str())
            }) {
                return Err(
                    crate::runtime::cloud_relay_control::cloud_kernel_removal_error(
                        "start owner workflow",
                        removal,
                    ),
                );
            }
        }
        Ok(())
    }
}
