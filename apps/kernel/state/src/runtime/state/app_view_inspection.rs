// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Signed App release verification and confirmation framing for App view actions.
use super::KernelRuntimeState;
use crate::runtime::app_agent_decision::AppFacts;
use crate::{
    error::DaemonError,
    local::{InspectAppViewRequest, LocalDaemonResponse},
    runtime::app_views::AppViewBinding,
};
use chariox_app_runtime::view_catalog::ViewCatalog;

use super::app_view_runtime::open_error as error;

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn kernel_browser_host_for_test(
        &self,
    ) -> &crate::runtime::kernel_browser_host::KernelBrowserHost {
        &self.owned.kernel_browser_host
    }

    pub async fn inspect_app_view(
        &self,
        owner: String,
        request: &InspectAppViewRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if let Some(view_id) = request.target_id.as_deref() {
            if self
                .app_control()
                .user_views()
                .get(&owner, view_id)
                .is_some()
            {
                return self.inspect_native_user_app(&owner, view_id).await;
            }
        }
        Err(error(
            "Kernel-browser App Tab inspection has been removed; inspect App actions via backend view tools.",
        ))
    }

    async fn inspect_native_user_app(
        &self,
        owner: &str,
        view_id: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if view_id.is_empty() || view_id.len() > 256 {
            return Err(error("Invalid App target; reopen the view"));
        }
        let views = self.app_control().user_views();
        let retained = views
            .get(owner, view_id)
            .ok_or_else(|| error("The App view closed; reopen it"))?;
        let (binding, _) = &retained;
        let (development, facts) = self.check_inspected_release(None, binding).await?;
        if views.get(owner, view_id).as_ref() != Some(&retained) {
            return Err(error(
                "The App view changed during inspection; retry /app actions",
            ));
        }
        views.renew(owner, view_id, tokio::time::Instant::now());
        let catalog = ViewCatalog::from_native_release(
            &facts.declared,
            &facts.groups,
            serde_json::json!({
                "ok": true,
                "value": { "host": "client_native" },
            }),
        )
        .map_err(error)?;
        Ok(LocalDaemonResponse::AppViewInspected {
            installation_id: binding.installation.clone(),
            target_id: view_id.to_owned(),
            generation: binding.generation.to_string(),
            development,
            catalog_json: serde_json::to_string(&catalog)
                .map_err(|_| error("The App catalog could not be serialized; reload the view"))?,
        })
    }

    pub async fn check_inspected_release(
        &self,
        room: Option<&str>,
        binding: &AppViewBinding,
    ) -> Result<(bool, AppFacts), DaemonError> {
        let store = self.owned.durable_state_store.clone();
        let binding = binding.clone();
        let room = room.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let record = store
                .get_app_installation(&binding.owner, &binding.installation)
                .map_err(|_| error("The App installation is unavailable; check /app status"))?;
            if room
                .as_deref()
                .is_some_and(|room| !record.visible_in_room(Some(room)))
            {
                return Err(error("The DEV installation belongs to another Room"));
            }
            let release = store
                .active_app_release(&binding.owner, &binding.installation)
                .map_err(|_| {
                    error("The App release is unavailable or no longer trusted; check /app status")
                })?;
            let verified = release
                .verify()
                .map_err(|_| error("The App release failed verification; reinstall it"))?;
            if release.generation() != binding.generation {
                return Err(error(
                    "This App view uses an old generation; reopen it before /app actions",
                ));
            }
            let catalog = release
                .event_catalog(&verified)
                .map_err(|_| error("The signed App catalog is unavailable; reinstall it"))?;
            Ok((
                record.channel
                    == chariox_app_runtime::installation::channel::InstallationChannel::Dev,
                AppFacts::of(catalog.app_catalog()),
            ))
        })
        .await
        .map_err(|_| error("App storage is unavailable; retry /app actions"))?
    }

    /// The App and publisher a person confirms for, read from the verified active release
    /// of this exact generation; never from the page.
    pub async fn app_confirmation_frame(
        &self,
        binding: &AppViewBinding,
        group: &chariox_app_package::v2::AgentActionGroup,
        action_name: &str,
    ) -> Result<crate::local::AppConfirmationFrame, DaemonError> {
        let store = self.owned.durable_state_store.clone();
        let binding = binding.clone();
        let action_name = action_name.to_owned();
        let (group_name, labels) = (group.name.clone(), group.labels.clone());
        tokio::task::spawn_blocking(move || {
            let release = store
                .active_app_release(&binding.owner, &binding.installation)
                .map_err(|_| {
                    error("The App release is unavailable or no longer trusted; check /app status")
                })?;
            let verified = release
                .verify()
                .map_err(|_| error("The App release failed verification; reinstall it"))?;
            if release.generation() != binding.generation {
                return Err(error(
                    "This App view uses an old generation; reopen it before App actions",
                ));
            }
            use chariox_app_package::VerifiedApp;
            let app_id = verified.manifest().app_id.to_owned();
            let (display_name, publisher_name) = match verified.release_manifest() {
                chariox_app_package::ReleaseManifest::Wasm(manifest) => {
                    (manifest.display_name, manifest.publisher.name)
                }
                chariox_app_package::ReleaseManifest::Node(manifest) => {
                    (None, manifest.publisher.name)
                }
            };
            Ok(crate::local::AppConfirmationFrame {
                installation_id: binding.installation,
                app_name: display_name.unwrap_or_else(|| app_id.clone()),
                app_id,
                publisher_id: release.publisher_id(),
                publisher_name,
                action_name,
                group_name,
                labels,
                // The card writes the input it is asked about.
                input: String::new(),
                preview: None,
            })
        })
        .await
        .map_err(|_| error("App storage is unavailable; retry the action"))?
    }
}
