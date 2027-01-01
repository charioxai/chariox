// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1024 owner-authenticated permanent folder grants (`FILES-FOLDER-01`)
//! and kernel-owned folder-request interaction cards.

use super::KernelRuntimeState;
use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::local::{
    AppFolderAccessMode, AppRequestErrorCode, DeclineAppFolderRequest, GrantAppFolderRequest,
    LocalDaemonResponse, RevokeAppFolderGrantRequest,
};
use chariox_app_package::ExternalFileAccess;

const PAGE: usize = 64;
const MAX_CARD_RETRIES: usize = 5;

pub fn folder_request_interaction_id(operation_id: &str) -> String {
    format!("app_folder_request_{operation_id}")
}

struct FolderRequestCardSpec {
    owner: String,
    installation_id: String,
    app_id: String,
    names: super::app_request_card::AppRequestNames,
    session_id: String,
    operation_id: String,
    reason: String,
    suggested_path: Option<String>,
    mode: AppFolderAccessMode,
}

impl KernelRuntimeState {
    async fn is_installation_confirmed_inactive(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<bool, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let owner = owner.to_owned();
        let inst = installation.to_owned();
        tokio::task::spawn_blocking(move || match store.get_app_installation(&owner, &inst) {
            Ok(installation) => Ok(installation.active.is_none()),
            Err(crate::durable_state::apps::AppRegistryError::Registry(
                chariox_app_runtime::installation::InstallationError::NotFound,
            )) => Ok(true),
            Err(_) => Err(AppRequestErrorCode::StorageUnavailable),
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
    }

    async fn revoke_installation_folder_grants_and_prompts(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(), AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let fg_owner = owner.to_owned();
        let fg_inst = installation.to_owned();
        let declined = tokio::task::spawn_blocking(move || {
            folder_grants.revoke_for_installation(
                &fg_owner,
                &fg_inst,
                crate::session::unix_epoch_ms(),
            )
        })
        .await;
        // Only now: a Play that comes in between finds no folder any more.
        self.stop_app_sound(owner, installation).await;
        let declined_operation_ids =
            declined.map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        self.close_folder_request_prompts(&declined_operation_ids)
            .await;
        Ok(())
    }

    /// Checks the installation's active signed release for `externalFiles: ["user_folder"]`.
    ///
    /// Uses cheap SQLite metadata (`active_app_release_identity`) plus a digest-keyed cache on
    /// `AppFolderGrantsControl` when `use_cache` is true so periodic validation passes skip
    /// re-reading and re-verifying stored App archives while the active digest is unchanged.
    ///
    /// Permanently revokes active folder grants / declines pending requests / closes open cards
    /// ONLY when:
    /// - the active signed release was definitely read and verified and omits `user_folder`, OR
    /// - `get_app_installation` definitely confirms the installation has no active release
    ///   (`active.is_none()` or `NotFound`).
    ///
    /// On any transient storage/registry/archive error or untrusted publisher read where the
    /// installation still has an active release, preserves all existing grants and pending
    /// requests untouched.
    async fn reconcile_installation_folder_capability(
        &self,
        owner: &str,
        installation: &str,
        use_cache: bool,
    ) -> Result<bool, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let folder_grants = self.app_control().folder_grants().clone();
        let owner_check = owner.to_owned();
        let inst_check = installation.to_owned();

        let identity = tokio::task::spawn_blocking({
            let store = store.clone();
            let owner = owner_check.clone();
            let inst = inst_check.clone();
            move || store.active_app_release_identity(&owner, &inst)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;

        let package_digest = match identity {
            Ok((digest, _)) => digest,
            Err(ActiveReleaseError::NotActive) => {
                // Defer reconciliation while owner enrollment is moving installations and grants.
                if folder_grants.is_enrollment_in_progress() {
                    return Err(AppRequestErrorCode::StorageUnavailable);
                }
                // `active_app_release_identity` folds SQLite read errors into `NotActive`;
                // confirm inactivity explicitly via `get_app_installation` before revoking.
                if self
                    .is_installation_confirmed_inactive(owner, installation)
                    .await?
                {
                    if folder_grants.is_enrollment_in_progress() {
                        return Err(AppRequestErrorCode::StorageUnavailable);
                    }
                    folder_grants.clear_cached_user_folder_capability(owner, installation);
                    self.revoke_installation_folder_grants_and_prompts(owner, installation)
                        .await?;
                    return Ok(false);
                }
                return Err(AppRequestErrorCode::StorageUnavailable);
            }
            Err(_) => {
                return Err(AppRequestErrorCode::StorageUnavailable);
            }
        };

        if use_cache {
            if let Some(has_user_folder) =
                folder_grants.cached_user_folder_capability(owner, installation, &package_digest)
            {
                if has_user_folder {
                    return Ok(true);
                }
                self.revoke_installation_folder_grants_and_prompts(owner, installation)
                    .await?;
                return Ok(false);
            }
        }

        #[cfg(any(test, feature = "test-support"))]
        folder_grants.record_capability_verify_for_tests();
        let cap_check = tokio::task::spawn_blocking(move || {
            store.active_app_connection_capabilities(&owner_check, &inst_check)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        match cap_check {
            Ok(caps) => {
                let has_user_folder = caps
                    .external_files
                    .contains(&ExternalFileAccess::UserFolder);
                folder_grants.cache_user_folder_capability(
                    owner,
                    installation,
                    package_digest,
                    has_user_folder,
                );
                if has_user_folder {
                    Ok(true)
                } else {
                    self.revoke_installation_folder_grants_and_prompts(owner, installation)
                        .await?;
                    Ok(false)
                }
            }
            Err(ActiveReleaseError::NotActive) => {
                if self
                    .is_installation_confirmed_inactive(owner, installation)
                    .await?
                {
                    folder_grants.clear_cached_user_folder_capability(owner, installation);
                    self.revoke_installation_folder_grants_and_prompts(owner, installation)
                        .await?;
                    Ok(false)
                } else {
                    Err(AppRequestErrorCode::StorageUnavailable)
                }
            }
            // Untrusted/invalid publisher, older App contract, or transient archive/storage error:
            // never permanently revoke existing grants; return an error so no new grants or cards
            // are issued.
            Err(ActiveReleaseError::IncompatibleContract) => {
                Err(AppRequestErrorCode::AppUpdateRequired)
            }
            Err(
                ActiveReleaseError::Untrusted
                | ActiveReleaseError::NeedsNewerChariox
                | ActiveReleaseError::Invalid,
            ) => Err(AppRequestErrorCode::Conflict),
            Err(ActiveReleaseError::Unavailable | ActiveReleaseError::Storage) => {
                Err(AppRequestErrorCode::StorageUnavailable)
            }
        }
    }

    /// Surfaces any pending durable folder-access requests as kernel-owned
    /// interaction cards (`card_action`) in the owner's active session, and
    /// revokes active grants / declines pending requests for any installation
    /// whose active signed release dropped `externalFiles: ["user_folder"]`.
    pub async fn app_folder_request_pass(&self) {
        self.close_ended_folder_request_prompts().await;
        let folder_grants = self.app_control().folder_grants().clone();
        if let Ok(Ok(active_installations)) = tokio::task::spawn_blocking({
            let fg = folder_grants.clone();
            move || fg.active_grant_installations(PAGE)
        })
        .await
        {
            for (owner_id, installation_id) in active_installations {
                let _ = self
                    .reconcile_installation_folder_capability(&owner_id, &installation_id, true)
                    .await;
            }
        }
        let Ok(Ok(pending)) =
            tokio::task::spawn_blocking(move || folder_grants.pending_requests(PAGE)).await
        else {
            return;
        };
        for req in pending {
            match self
                .reconcile_installation_folder_capability(&req.owner_id, &req.installation_id, true)
                .await
            {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => continue,
            }
            let Some((app_id, app_name)) = self
                .active_app_identity(&req.owner_id, &req.installation_id)
                .await
            else {
                continue;
            };
            let Some(session_id) = self.validation_session(&req.owner_id) else {
                continue;
            };
            self.admit_folder_request_card(FolderRequestCardSpec {
                owner: req.owner_id,
                installation_id: req.installation_id,
                app_id,
                names: self.names_of_app(app_name),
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

    pub async fn close_folder_request_prompts(&self, operation_ids: &[String]) {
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
            app_id,
            names,
            session_id,
            operation_id,
            reason,
            suggested_path,
            mode,
        } = spec;
        let card = crate::runtime::state::runtime_interaction_owned_state::app_folder_request_card(
            &operation_id,
            &installation_id,
            Some(&app_id),
            &names,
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
                // The person never sees this question, so the machine's own log has to say why.
                crate::logging::warn_with_fields(
                    "apps.folder",
                    "an App's folder request could not be shown",
                    serde_json::json!({ "operation_id": operation_id, "error": error.to_string() }),
                );
                self.app_control().end_validation_prompt(&operation_id);
                return;
            }
        };

        let runtime = self.clone();
        tokio::spawn(async move {
            let mut owner = owner;
            let mut receiver = initial_receiver;
            let mut retries = 0usize;
            let mut closed = false;
            while let Ok(resolution) = receiver.await {
                closed = true;
                if resolution.status != "answered" {
                    break;
                }
                let fg = runtime.app_control().folder_grants().clone();
                let op_lookup = operation_id.clone();
                if let Ok(Ok(Some(current_owner))) =
                    tokio::task::spawn_blocking(move || fg.request_owner(&op_lookup)).await
                {
                    owner = current_owner;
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
                        // Verify the App installation is still active AND its signed release still
                        // declares `externalFiles: ["user_folder"]` before granting.
                        match runtime
                            .reconcile_installation_folder_capability(
                                &owner,
                                &installation_id,
                                false,
                            )
                            .await
                        {
                            Ok(true) => {}
                            Ok(false) => break,
                            Err(_) => {
                                tracing::warn!(
                                    operation_id = %operation_id,
                                    "folder request card approval deferred: release store unavailable"
                                );
                                break;
                            }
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
                                Some(&app_id),
                                &names,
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
            if closed {
                runtime.end_app_card(&operation_id);
            } else {
                runtime.app_control().end_validation_prompt(&operation_id);
            }
        });
    }

    pub async fn list_app_folder_grants(
        &self,
        owner: String,
        installation: String,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let _ = self
            .reconcile_installation_folder_capability(&owner, &installation, true)
            .await;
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

    pub async fn grant_app_folder(
        &self,
        owner: String,
        installation: String,
        active: bool,
        request: GrantAppFolderRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        if !active {
            return Err(AppRequestErrorCode::NotFound);
        }
        if !self
            .reconcile_installation_folder_capability(&owner, &installation, false)
            .await?
        {
            return Err(AppRequestErrorCode::Conflict);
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

    pub async fn decline_app_folder_request(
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

    pub async fn revoke_app_folder_grant(
        &self,
        owner: String,
        installation: String,
        request: RevokeAppFolderGrantRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let folder_grants = self.app_control().folder_grants().clone();
        let permit = self.app_control().try_admit()?;
        let inst = installation.clone();
        let grant_id = request.grant_id.clone();
        let person = owner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folder_grants.revoke_grant(&person, &inst, &grant_id)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        // Only now: a Play that comes in between finds no folder any more.
        self.stop_sound_of_folder(&owner, &installation, &request.grant_id)
            .await;

        Ok(LocalDaemonResponse::AppFolderGrantRevoked {
            installation_id: installation,
            grant_id: request.grant_id,
        })
    }
}
