//! Protocol 359: the owner lets an installation act through one of their
//! event generator connections. The router checked the connection with its
//! generator; here the App's signed manifest must declare that generator.
//! Which actions it may take there comes only from that manifest.
//! Protocol 1011: the same grant lets an App whose manifest declares
//! `eventRouting` for the generator manage its own inbox routes inside it.
use super::KernelRuntimeState;
use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::durable_state::app_connections::ConnectionGrantCommand;
use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
use crate::local::{
    AppConnectionSummary, AppEventRoutingSummary, AppRequestErrorCode, LocalDaemonRequest,
    LocalDaemonResponse,
};

impl KernelRuntimeState {
    pub async fn app_connection_request(
        &self,
        owner: String,
        installation: String,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        // Only a grant needs the active release's manifest; an owner can
        // still list and revoke after an uninstall or while the release
        // cannot be verified.
        let declared = match &request {
            LocalDaemonRequest::GrantAppConnection(_) => {
                self.app_connection_capabilities(&owner, &installation)
                    .await?
            }
            _ => self
                .app_connection_capabilities(&owner, &installation)
                .await
                .unwrap_or_default(),
        };
        let access = declared.connections;
        let routing = declared.event_routing;
        let command = match request {
            LocalDaemonRequest::GrantAppConnection(request) => {
                if !access
                    .iter()
                    .any(|declared| declared.generator == request.generator_id)
                    && routing
                        .as_ref()
                        .is_none_or(|routing| routing.generator != request.generator_id)
                {
                    return Err(AppRequestErrorCode::InvalidRequest);
                }
                let event_owner_id = self
                    .event_connection_registry()
                    .connection_event_owner_id(
                        &crate::event_connection::event_connection_user_id(
                            &self.owned.config_projection.snapshot(),
                            &owner,
                        ),
                        &request.connection_id,
                    )
                    .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                    .ok_or(AppRequestErrorCode::NotFound)?;
                Some(ConnectionGrantCommand::Grant {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    generator_id: request.generator_id,
                    connection_id: request.connection_id,
                    event_owner_id,
                    now_ms: crate::session::unix_epoch_ms(),
                })
            }
            LocalDaemonRequest::RevokeAppConnection(request) => {
                Some(ConnectionGrantCommand::Revoke {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    connection_id: request.connection_id,
                })
            }
            LocalDaemonRequest::ListAppConnections(_) => None,
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let (list_owner, list_installation) = (owner.clone(), installation.clone());
        let grants = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(command) = command {
                store.app_connection_grant(command)?;
            }
            let grants = store.app_connection_grants(&list_owner, &list_installation)?;
            let routes = match store.app_inbox(AppInboxOperation::Routes {
                owner: list_owner,
                installation: list_installation,
            }) {
                Ok(AppInboxOutcome::Routes(routes)) => routes,
                _ => return Err("STORAGE_UNAVAILABLE"),
            };
            Ok((grants, routes))
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        let (grants, routes) = grants;
        Ok(LocalDaemonResponse::AppConnections {
            installation_id: installation,
            connections: grants
                .into_iter()
                .map(|grant| AppConnectionSummary {
                    actions: access
                        .iter()
                        .find(|declared| declared.generator == grant.generator_id)
                        .map(|declared| declared.actions.clone())
                        .unwrap_or_default(),
                    event_routing: routing
                        .as_ref()
                        .filter(|routing| routing.generator == grant.generator_id)
                        .map(|routing| {
                            let own = routes.iter().filter(|(route, _)| {
                                route.app_managed
                                    && route.source.as_ref().is_some_and(|source| {
                                        source.connection_id == grant.connection_id
                                    })
                            });
                            AppEventRoutingSummary {
                                max_routes: routing.max_routes,
                                routes: own.clone().count() as u32,
                                paused: own.filter(|(route, _)| route.paused).count() as u32,
                            }
                        }),
                    generator_id: grant.generator_id,
                    connection_id: grant.connection_id,
                    granted_at_ms: grant.granted_at_ms,
                })
                .collect(),
        })
    }

    pub async fn app_connection_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<chariox_app_package::Capabilities, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.active_app_connection_capabilities(&owner, &installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|error| match error {
            ActiveReleaseError::NotActive => AppRequestErrorCode::NotFound,
            ActiveReleaseError::Untrusted
            | ActiveReleaseError::Invalid
            | ActiveReleaseError::IncompatibleContract => AppRequestErrorCode::Conflict,
            ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                AppRequestErrorCode::StorageUnavailable
            }
        })
    }
}
