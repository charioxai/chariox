//! Protocol 361: the owner's App set, a versioned description of each active
//! installation — its release, the signed capabilities the owner approved,
//! and its configuration (automations, inbox routes, connection grants). A
//! kernel copy (Phase 2) installs from it; App data is never part of it. It is
//! read through the same owner-scoped requests the clients use. It fails
//! closed: an installation that cannot be read completely (an update in
//! between, a revoked publisher, an unavailable archive) fails the whole set,
//! because a copy must not pair a release with another release's
//! capabilities. Configuration is read as it stands; a concurrent owner edit
//! may or may not be included.
use super::KernelRuntimeState;
use crate::local::{
    AppRequestErrorCode, AppSetInstallation, AppWorkerRequest, LocalDaemonRequest,
    LocalDaemonResponse,
};
use crate::runtime::command::KernelCommand;

/// Installations read into one App set.
pub const MAX_INSTALLATIONS: usize = 1000;

impl KernelRuntimeState {
    pub async fn app_set(&self, command: &KernelCommand) -> LocalDaemonResponse {
        let set = match crate::runtime::app_control::owner(command) {
            Ok(owner) => self.read_app_set(&owner).await,
            Err(code) => Err(code),
        };
        match set {
            Ok(installations) => LocalDaemonResponse::AppSet {
                schema: crate::local::APP_SET_SCHEMA.to_owned(),
                installations,
            },
            Err(code) => LocalDaemonResponse::AppRequestFailed { code },
        }
    }

    /// The authenticated owner's App set.
    pub async fn read_app_set(
        &self,
        owner: &str,
    ) -> Result<Vec<AppSetInstallation>, AppRequestErrorCode> {
        let mut active = Vec::new();
        let mut after = None;
        loop {
            let (store, list_owner, cursor) = (
                self.owned.durable_state_store.clone(),
                owner.to_owned(),
                after.take(),
            );
            let permit = self.app_control().try_admit()?;
            let page = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                store.list_app_installations(&list_owner, cursor.as_deref(), 100)
            })
            .await
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
            .map_err(crate::runtime::app_control::registry_error)?;
            active.extend(page.installations.into_iter().filter(|installation| installation.channel == chariox_app_runtime::installation::channel::InstallationChannel::Release).filter_map(|installation| {
                let installation = crate::runtime::app_control::installation_summary(installation);
                let release = installation.active_release?;
                Some((installation.installation_id, installation.app_id, release))
            }));
            if active.len() > MAX_INSTALLATIONS {
                return Err(AppRequestErrorCode::LimitExceeded);
            }
            match page.next_cursor {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        let store = self.owned.durable_state_store.clone();
        let deployments_owner = owner.to_owned();
        let deployments = tokio::task::spawn_blocking(move || {
            store.app_installation_deployments(&deployments_owner)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let mut set = Vec::with_capacity(active.len());
        for (installation_id, app_id, release) in active {
            let read = |request: LocalDaemonRequest| {
                self.app_control_response(
                    owner.to_owned(),
                    owner.to_owned(),
                    installation_id.clone(),
                    request,
                )
            };
            let installation = || AppWorkerRequest {
                installation_id: installation_id.clone(),
            };
            let LocalDaemonResponse::AppAutomations { automations, .. } = read(
                LocalDaemonRequest::ListAppAutomations(crate::local::ListAppAutomationsRequest {
                    installation_id: installation_id.clone(),
                    session_id: None,
                }),
            )
            .await?
            else {
                return Err(AppRequestErrorCode::StorageUnavailable);
            };
            let LocalDaemonResponse::AppInboxRoutes { routes, .. } =
                read(LocalDaemonRequest::ListAppInboxRoutes(installation())).await?
            else {
                return Err(AppRequestErrorCode::StorageUnavailable);
            };
            let LocalDaemonResponse::AppConnections { connections, .. } =
                read(LocalDaemonRequest::ListAppConnections(installation())).await?
            else {
                return Err(AppRequestErrorCode::StorageUnavailable);
            };
            let store = self.owned.durable_state_store.clone();
            let (capability_owner, capability_installation) =
                (owner.to_owned(), installation_id.clone());
            let permit = self.app_control().try_admit()?;
            let (digest, capabilities) = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                store.active_app_capabilities(&capability_owner, &capability_installation)
            })
            .await
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
            .map_err(AppRequestErrorCode::from)?;
            // One generation per entry: an update that committed while the
            // set was read would pair one release with another's capabilities.
            if digest != release.package_digest {
                return Err(AppRequestErrorCode::Conflict);
            }
            set.push(AppSetInstallation {
                deployment_id: deployments.get(&installation_id).cloned(),
                installation_id,
                app_id,
                release,
                capabilities,
                automations: automations
                    .into_iter()
                    .filter(|automation| {
                        automation.target_kind
                            == crate::local::WorkflowNotificationTargetKind::WorkflowEndpoint
                    })
                    .collect(),
                inbox_routes: routes,
                connections,
            });
        }
        Ok(set)
    }
}
