//! Protocol 1024 owner-authenticated permanent folder grants (`FILES-FOLDER-01`)
//! and kernel-owned folder-request interaction cards.

use super::KernelRuntimeState;
use crate::local::{
    AppFolderAccessMode, AppRequestErrorCode, DeclineAppFolderRequest, GrantAppFolderRequest,
    LocalDaemonResponse, RevokeAppFolderGrantRequest,
};

const PAGE: usize = 64;

pub(crate) fn folder_request_interaction_id(operation_id: &str) -> String {
    format!("app_folder_request_{operation_id}")
}

pub(crate) struct FolderRequestCardSpec {
    pub owner: String,
    pub installation_id: String,
    pub session_id: String,
    pub operation_id: String,
    pub reason: String,
    pub suggested_path: Option<String>,
    pub mode: AppFolderAccessMode,
}

impl KernelRuntimeState {
    /// Surfaces any pending durable folder-access requests as kernel-owned
    /// interaction cards (`card_action`) in the owner's active session.
    pub(super) async fn app_folder_request_pass(&self) {
        let folder_grants = self.app_control().folder_grants().clone();
        let Ok(Ok(pending)) =
            tokio::task::spawn_blocking(move || folder_grants.pending_requests(PAGE)).await
        else {
            return;
        };
        for req in pending {
            let Some(session_id) = self.validation_session(&req.owner_id) else {
                continue;
            };
            self.admit_folder_request_card(FolderRequestCardSpec {
                owner: req.owner_id,
                installation_id: req.installation_id,
                session_id,
                operation_id: req.operation_id,
                reason: req.reason,
                suggested_path: None,
                mode: req.requested_mode,
            })
            .await;
        }
    }

    async fn admit_folder_request_card(&self, spec: FolderRequestCardSpec) {
        let FolderRequestCardSpec {
            owner,
            installation_id,
            session_id,
            operation_id,
            reason,
            suggested_path,
            mode,
        } = spec;
        let card = crate::runtime::state::runtime_interaction_owned_state::app_folder_request_card(
            &operation_id,
            &installation_id,
            &reason,
            suggested_path,
            mode,
        );
        if self
            .app_control()
            .begin_validation_prompt(&operation_id, &owner)
        {
            self.app_control()
                .show_validation_prompt(&operation_id, &session_id);
            match self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("card_action"),
                    &session_id,
                    &owner,
                    card,
                )
                .await
            {
                Ok(receiver) => {
                    let runtime = self.clone();
                    let op_bg = operation_id.clone();
                    let owner_bg = owner.clone();
                    let inst_bg = installation_id.clone();
                    tokio::spawn(async move {
                        if let Ok(resolution) = receiver.await {
                            if resolution.status == "answered" {
                                let fg = runtime.app_control().folder_grants().clone();
                                match resolution.choice_id.as_deref() {
                                    Some("decline") => {
                                        let _ = tokio::task::spawn_blocking(move || {
                                            fg.decline_request(
                                                &owner_bg,
                                                &inst_bg,
                                                &op_bg,
                                                crate::session::unix_epoch_ms(),
                                            )
                                        })
                                        .await;
                                    }
                                    Some("approve_folder") => {
                                        if let Some(reply_path) = resolution.reply {
                                            let _ = tokio::task::spawn_blocking(move || {
                                                fg.grant_folder(
                                                    &owner_bg,
                                                    &inst_bg,
                                                    Some(&op_bg),
                                                    &reply_path,
                                                    mode,
                                                    crate::session::unix_epoch_ms(),
                                                )
                                            })
                                            .await;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        runtime.app_control().end_validation_prompt(&operation_id);
                    });
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        operation_id = %operation_id,
                        "app folder request card admission failed"
                    );
                    self.app_control().end_validation_prompt(&operation_id);
                }
            }
        }
    }

    /// Registers a pending `host.pick_folder` request and admits its kernel-owned
    /// interaction card (`card_action`) into the owner's session.
    #[cfg(test)]
    pub(crate) async fn request_app_folder_access(
        &self,
        spec: FolderRequestCardSpec,
    ) -> Result<crate::local::AppFolderGrantRequestSummary, AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let op_clone = spec.operation_id.clone();
        let owner_clone = spec.owner.clone();
        let inst_clone = spec.installation_id.clone();
        let reason_clone = spec.reason.clone();
        let mode = spec.mode;
        let summary = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.create_pending_request(
                &owner_clone,
                &inst_clone,
                &op_clone,
                &reason_clone,
                mode,
                crate::session::unix_epoch_ms(),
            )
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;

        self.admit_folder_request_card(spec).await;

        Ok(summary)
    }

    pub(super) async fn list_app_folder_grants(
        &self,
        owner: String,
        installation: String,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let inst = installation.clone();
        let (grants, pending_requests) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.list_for_installation(&owner, &inst)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        Ok(LocalDaemonResponse::AppFolderGrantsListed {
            installation_id: installation,
            grants,
            pending_requests,
        })
    }

    pub(super) async fn grant_app_folder(
        &self,
        owner: String,
        installation: String,
        active: bool,
        request: GrantAppFolderRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        if !active {
            return Err(AppRequestErrorCode::NotFound);
        }
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let inst = installation.clone();
        let op_id = request.operation_id.clone();
        let path = request.path;
        let mode = request.mode;
        let grant = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.grant_folder(
                &owner,
                &inst,
                op_id.as_deref(),
                &path,
                mode,
                crate::session::unix_epoch_ms(),
            )
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;

        if let Some(op_id) = request.operation_id.as_deref() {
            if let Some(session) = self.app_control().validation_prompt_session(op_id) {
                let _ = self
                    .timeout_runtime_interaction(&session, &folder_request_interaction_id(op_id))
                    .await;
            }
        }

        Ok(LocalDaemonResponse::AppFolderGranted {
            installation_id: installation,
            operation_id: request.operation_id,
            grant,
        })
    }

    pub(super) async fn decline_app_folder_request(
        &self,
        owner: String,
        installation: String,
        request: DeclineAppFolderRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let inst = installation.clone();
        let op_id = request.operation_id.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.decline_request(&owner, &inst, &op_id, crate::session::unix_epoch_ms())
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;

        if let Some(session) = self
            .app_control()
            .validation_prompt_session(&request.operation_id)
        {
            let _ = self
                .timeout_runtime_interaction(
                    &session,
                    &folder_request_interaction_id(&request.operation_id),
                )
                .await;
        }

        Ok(LocalDaemonResponse::AppFolderRequestDeclined {
            installation_id: installation,
            operation_id: request.operation_id,
        })
    }

    pub(super) async fn revoke_app_folder_grant(
        &self,
        owner: String,
        installation: String,
        request: RevokeAppFolderGrantRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let inst = installation.clone();
        let grant_id = request.grant_id.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.revoke_grant(&owner, &inst, &grant_id)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;

        Ok(LocalDaemonResponse::AppFolderGrantRevoked {
            installation_id: installation,
            grant_id: request.grant_id,
        })
    }
}
