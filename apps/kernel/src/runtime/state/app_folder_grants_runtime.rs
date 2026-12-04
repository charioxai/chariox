//! Protocol 1024 owner-authenticated permanent folder grants (`FILES-FOLDER-01`)
//! and kernel-owned folder-request interaction cards.

use super::KernelRuntimeState;
use crate::local::{
    AppFolderAccessMode, AppRequestErrorCode, DeclineAppFolderRequest, GrantAppFolderRequest,
    LocalDaemonResponse, RevokeAppFolderGrantRequest,
};

const PAGE: usize = 64;
const MAX_CARD_RETRIES: usize = 5;

pub(crate) fn folder_request_interaction_id(operation_id: &str) -> String {
    format!("app_folder_request_{operation_id}")
}

struct FolderRequestCardSpec {
    owner: String,
    installation_id: String,
    app_name: String,
    session_id: String,
    operation_id: String,
    reason: String,
    suggested_path: Option<String>,
    mode: AppFolderAccessMode,
}

impl KernelRuntimeState {
    /// Surfaces any pending durable folder-access requests as kernel-owned
    /// interaction cards (`card_action`) in the owner's active session.
    pub(super) async fn app_folder_request_pass(&self) {
        self.close_ended_folder_request_prompts().await;
        let folder_grants = self.app_control().folder_grants().clone();
        let Ok(Ok(pending)) =
            tokio::task::spawn_blocking(move || folder_grants.pending_requests(PAGE)).await
        else {
            return;
        };
        for req in pending {
            let store = self.owned.durable_state_store.clone();
            let owner_lookup = req.owner_id.clone();
            let inst_lookup = req.installation_id.clone();
            let active_name = tokio::task::spawn_blocking(move || {
                store
                    .get_app_installation(&owner_lookup, &inst_lookup)
                    .ok()
                    .and_then(|inst| {
                        let active = inst.active?;
                        let display = active
                            .release
                            .display_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                            .unwrap_or(inst.app_id);
                        Some(display)
                    })
            })
            .await
            .ok()
            .flatten();
            let Some(app_name) = active_name else {
                // Installation was uninstalled or has no active release: decline stale request.
                let fg = self.app_control().folder_grants().clone();
                let owner_decline = req.owner_id.clone();
                let inst_decline = req.installation_id.clone();
                let op_decline = req.operation_id.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    fg.decline_request(
                        &owner_decline,
                        &inst_decline,
                        &op_decline,
                        crate::session::unix_epoch_ms(),
                    )
                })
                .await;
                continue;
            };
            let Some(session_id) = self.validation_session(&req.owner_id) else {
                continue;
            };
            self.admit_folder_request_card(FolderRequestCardSpec {
                owner: req.owner_id,
                installation_id: req.installation_id,
                app_name,
                session_id,
                operation_id: req.operation_id,
                reason: req.reason,
                suggested_path: None,
                mode: req.requested_mode,
            })
            .await;
        }
    }

    async fn close_ended_folder_request_prompts(&self) {
        for (operation_id, session) in self.app_control().shown_validation_prompts("folder-pick-") {
            let fg = self.app_control().folder_grants().clone();
            let id = operation_id.clone();
            let pending = tokio::task::spawn_blocking(move || fg.is_request_pending(&id)).await;
            if matches!(pending, Ok(Ok(false))) {
                let _ = self
                    .timeout_runtime_interaction(
                        &session,
                        &folder_request_interaction_id(&operation_id),
                    )
                    .await;
                self.app_control().end_validation_prompt(&operation_id);
            }
        }
    }

    pub(super) async fn close_folder_request_prompts(&self, operation_ids: &[String]) {
        for operation_id in operation_ids {
            if let Some(session) = self.app_control().validation_prompt_session(operation_id) {
                let _ = self
                    .timeout_runtime_interaction(
                        &session,
                        &folder_request_interaction_id(operation_id),
                    )
                    .await;
                self.app_control().end_validation_prompt(operation_id);
            }
        }
    }

    async fn admit_folder_request_card(&self, spec: FolderRequestCardSpec) {
        let FolderRequestCardSpec {
            owner,
            installation_id,
            app_name,
            session_id,
            operation_id,
            reason,
            suggested_path,
            mode,
        } = spec;
        let card = crate::runtime::state::runtime_interaction_owned_state::app_folder_request_card(
            &operation_id,
            &installation_id,
            &app_name,
            &reason,
            suggested_path,
            mode,
        );
        if !self
            .app_control()
            .begin_validation_prompt(&operation_id, &owner)
        {
            return;
        }
        self.app_control()
            .show_validation_prompt(&operation_id, &session_id);
        let initial_receiver = match self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("card_action"),
                &session_id,
                &owner,
                card,
            )
            .await
        {
            Ok(receiver) => receiver,
            Err(error) => {
                tracing::warn!(
                    %error,
                    operation_id = %operation_id,
                    "app folder request card admission failed"
                );
                self.app_control().end_validation_prompt(&operation_id);
                return;
            }
        };

        let runtime = self.clone();
        tokio::spawn(async move {
            let mut receiver = initial_receiver;
            let mut retries = 0usize;
            while let Ok(resolution) = receiver.await {
                if resolution.status != "answered" {
                    break;
                }
                match resolution.choice_id.as_deref() {
                    Some("decline") => {
                        let fg = runtime.app_control().folder_grants().clone();
                        let (o, i, op) =
                            (owner.clone(), installation_id.clone(), operation_id.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            fg.decline_request(&o, &i, &op, crate::session::unix_epoch_ms())
                        })
                        .await;
                        break;
                    }
                    Some("approve_folder") => {
                        // Verify the App installation is still active before granting.
                        let store = runtime.owned.durable_state_store.clone();
                        let (o_check, i_check) = (owner.clone(), installation_id.clone());
                        let still_active = tokio::task::spawn_blocking(move || {
                            store
                                .get_app_installation(&o_check, &i_check)
                                .ok()
                                .is_some_and(|inst| inst.active.is_some())
                        })
                        .await
                        .unwrap_or(false);
                        if !still_active {
                            let fg = runtime.app_control().folder_grants().clone();
                            let (o, i, op) =
                                (owner.clone(), installation_id.clone(), operation_id.clone());
                            let _ = tokio::task::spawn_blocking(move || {
                                fg.decline_request(&o, &i, &op, crate::session::unix_epoch_ms())
                            })
                            .await;
                            break;
                        }

                        let reply_path = resolution.reply.unwrap_or_default();
                        let fg = runtime.app_control().folder_grants().clone();
                        let (o, i, op, path_for_grant) = (
                            owner.clone(),
                            installation_id.clone(),
                            operation_id.clone(),
                            reply_path.clone(),
                        );
                        let grant_result = tokio::task::spawn_blocking(move || {
                            fg.grant_folder_detailed(
                                &o,
                                &i,
                                Some(&op),
                                &path_for_grant,
                                mode,
                                crate::session::unix_epoch_ms(),
                            )
                        })
                        .await;
                        let err = match grant_result {
                            Ok(Ok(_)) => break,
                            Ok(Err(err))
                                if matches!(
                                    err.code,
                                    AppRequestErrorCode::NotFound | AppRequestErrorCode::Conflict
                                ) =>
                            {
                                break;
                            }
                            Ok(Err(err)) => err.message,
                            Err(_) => {
                                "Could not save the folder grant because kernel storage is unavailable. Try again."
                                    .to_string()
                            }
                        };
                        tracing::warn!(
                            operation_id = %operation_id,
                            reason = %err,
                            "folder request card approval rejected"
                        );
                        if retries >= MAX_CARD_RETRIES {
                            break;
                        }
                        retries += 1;
                        let retry_card =
                            crate::runtime::state::runtime_interaction_owned_state::app_folder_request_card(
                                &operation_id,
                                &installation_id,
                                &app_name,
                                &reason,
                                (!reply_path.trim().is_empty()).then_some(reply_path),
                                mode,
                            )
                            .showing_problem(&err);
                        match runtime
                            .create_kernel_operation_interaction(
                                crate::runtime::state::InteractionSurface::named("card_action"),
                                &session_id,
                                &owner,
                                retry_card,
                            )
                            .await
                        {
                            Ok(next_receiver) => receiver = next_receiver,
                            Err(admit_err) => {
                                tracing::warn!(
                                    %admit_err,
                                    operation_id = %operation_id,
                                    "folder request card retry admission failed"
                                );
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }
            runtime.app_control().end_validation_prompt(&operation_id);
        });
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
