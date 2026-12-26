//! Protocol 354 file picks and exports: each pending App file request or file
//! offer is shown to its owner as a trusted kernel prompt. The owner answers
//! from a terminal with `GrantAppFile` (the chosen files' bytes) or
//! `SaveAppFileExport` (taking the offered copy), or declines; App code, an
//! App view or an agent cannot answer. Protocol 394: the owner revokes
//! requests and grants the App has not used (`RevokeAppFileGrants`).
use super::app_request_card::AppRequestNames;
use super::KernelRuntimeState;
use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::durable_state::app_file_exports::{FileExport, FileExportCommand, FileExportReply};
use crate::durable_state::app_file_grants::{
    FileGrantCommand, FilePick, GrantedFile, MAX_FILES, MAX_FILE_BYTES, MAX_TOTAL_BYTES,
};
use crate::local::{
    AppRequestErrorCode, GrantAppFileRequest, LocalDaemonResponse, OpenAppExternalFilesRequest,
    RevokeAppFileGrantsRequest, SaveAppFileExportRequest,
};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};
use base64::{engine::general_purpose::STANDARD, Engine};
use chariox_app_package::ExternalFileAccess;

const PAGE: usize = 64;

pub fn interaction_id(operation_id: &str) -> String {
    format!("app_file_pick_{operation_id}")
}

fn export_interaction_id(operation_id: &str) -> String {
    format!("app_file_export_{operation_id}")
}

impl KernelRuntimeState {
    /// Runs with each validation pass: same throttle, same prompt slots.
    pub async fn app_file_pick_pass(&self, now_ms: u64) {
        self.app_file_pick_pass_after_read(now_ms, std::future::ready(()))
            .await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn app_file_pick_pass_with_read_barrier(
        &self,
        now_ms: u64,
        read: std::sync::Arc<tokio::sync::Notify>,
        resume: std::sync::Arc<tokio::sync::Notify>,
    ) {
        self.app_file_pick_pass_after_read(now_ms, async move {
            read.notify_one();
            resume.notified().await;
        })
        .await;
    }

    async fn app_file_pick_pass_after_read(
        &self,
        now_ms: u64,
        after_read: impl std::future::Future<Output = ()>,
    ) {
        let store = self.owned.durable_state_store.clone();
        let Ok(Ok(pending)) = tokio::task::spawn_blocking(move || {
            let _ = store.app_file_grant(FileGrantCommand::Expire { now_ms });
            store.pending_app_file_picks(PAGE)
        })
        .await
        else {
            return;
        };
        after_read.await;
        self.close_ended_pick_prompts().await;
        for pick in pending {
            if !self
                .app_control()
                .begin_validation_prompt(&pick.operation_id, &pick.owner)
            {
                continue;
            }
            let Some(session) = self.validation_session(&pick.owner) else {
                self.app_control().end_validation_prompt(&pick.operation_id);
                continue;
            };
            self.app_control()
                .show_validation_prompt(&pick.operation_id, &session);
            let remaining_sec = pick.expires_ms.saturating_sub(now_ms) / 1000;
            let names = self
                .app_request_names(&pick.owner, &pick.installation)
                .await;
            let interaction =
                pick_interaction(&pick, &names).with_timeout_sec(remaining_sec.clamp(1, 300));
            let receiver = match self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("app_file_pick"),
                    &session,
                    &pick.owner,
                    interaction,
                )
                .await
            {
                Ok(receiver) => receiver,
                Err(_) => {
                    self.app_control().end_validation_prompt(&pick.operation_id);
                    continue;
                }
            };
            // Revocation may commit after the pending read, before this
            // interaction exists. Recheck only after registration so either
            // ordering closes the prompt, without holding a lock across awaits.
            let store = self.owned.durable_state_store.clone();
            let current_pick = pick.clone();
            let still_pending = tokio::task::spawn_blocking(move || {
                store
                    .app_file_pick(
                        &current_pick.owner,
                        &current_pick.installation,
                        &current_pick.operation_id,
                    )
                    .map(|pick| {
                        pick.is_some_and(|pick| {
                            pick.state == crate::durable_state::app_file_grants::PickState::Pending
                        })
                    })
            })
            .await;
            if !matches!(still_pending, Ok(Ok(true))) {
                let _ = self
                    .timeout_runtime_interaction(&session, &interaction_id(&pick.operation_id))
                    .await;
                self.app_control().end_validation_prompt(&pick.operation_id);
                continue;
            }
            let runtime = self.clone();
            tokio::spawn(async move {
                // Abandoned, not answered: a still pending request waits for the periodic pass.
                let Ok(resolution) = receiver.await else {
                    runtime
                        .app_control()
                        .end_validation_prompt(&pick.operation_id);
                    return;
                };
                if resolution.status == "answered"
                    && resolution.choice_id.as_deref() == Some("decline")
                {
                    let store = runtime.owned.durable_state_store.clone();
                    let operation_id = pick.operation_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        store.app_file_grant(FileGrantCommand::Decline {
                            operation_id,
                            now_ms: crate::session::unix_epoch_ms(),
                        })
                    })
                    .await;
                }
                // Granted from a terminal or timed out: a still pending pick is shown again.
                runtime.end_app_card(&pick.operation_id);
            });
        }
    }

    /// A prompt closes as soon as its request ends without the owner's answer: the owner revoked it, or the call
    /// that waited for the choice went away (a closed window), not when the prompt times out.
    async fn close_ended_pick_prompts(&self) {
        for (operation_id, session) in self.app_control().shown_validation_prompts("file-pick-") {
            let store = self.owned.durable_state_store.clone();
            let id = operation_id.clone();
            let pending =
                tokio::task::spawn_blocking(move || store.app_file_pick_pending(&id)).await;
            if matches!(pending, Ok(Ok(false))) {
                let _ = self
                    .timeout_runtime_interaction(&session, &interaction_id(&operation_id))
                    .await;
            }
        }
    }

    /// Offers wait in the same prompt slots as picks and validations.
    pub async fn app_file_export_pass(&self, now_ms: u64) {
        let store = self.owned.durable_state_store.clone();
        let Ok(Ok(pending)) = tokio::task::spawn_blocking(move || {
            let _ = store.app_file_export(FileExportCommand::Expire { now_ms });
            store.pending_app_file_exports(PAGE)
        })
        .await
        else {
            return;
        };
        for export in pending {
            if !self
                .app_control()
                .begin_validation_prompt(&export.operation_id, &export.owner)
            {
                continue;
            }
            let Some(session) = self.validation_session(&export.owner) else {
                self.app_control()
                    .end_validation_prompt(&export.operation_id);
                continue;
            };
            self.app_control()
                .show_validation_prompt(&export.operation_id, &session);
            let remaining_sec = export.expires_ms.saturating_sub(now_ms) / 1000;
            let names = self
                .app_request_names(&export.owner, &export.installation)
                .await;
            let interaction =
                export_interaction(&export, &names).with_timeout_sec(remaining_sec.clamp(1, 300));
            let receiver = match self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("app_file_export"),
                    &session,
                    &export.owner,
                    interaction,
                )
                .await
            {
                Ok(receiver) => receiver,
                Err(_) => {
                    self.app_control()
                        .end_validation_prompt(&export.operation_id);
                    continue;
                }
            };
            let runtime = self.clone();
            tokio::spawn(async move {
                // Abandoned, not answered: a still pending request waits for the periodic pass.
                let Ok(resolution) = receiver.await else {
                    runtime
                        .app_control()
                        .end_validation_prompt(&export.operation_id);
                    return;
                };
                if resolution.status == "answered"
                    && resolution.choice_id.as_deref() == Some("decline")
                {
                    let store = runtime.owned.durable_state_store.clone();
                    let operation_id = export.operation_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        store.app_file_export(FileExportCommand::Decline {
                            operation_id,
                            now_ms: crate::session::unix_epoch_ms(),
                        })
                    })
                    .await;
                }
                runtime.end_app_card(&export.operation_id);
            });
        }
    }

    /// The owner takes an offered file, once, then the prompt closes.
    pub async fn save_app_file_export(
        &self,
        owner: String,
        request: SaveAppFileExportRequest,
    ) -> LocalDaemonResponse {
        let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
        let store = self.owned.durable_state_store.clone();
        let operation_id = request.operation_id.clone();
        let Ok(permit) = self.app_control().try_admit() else {
            return failed(AppRequestErrorCode::Busy);
        };
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.app_file_export(FileExportCommand::Save {
                owner,
                operation_id,
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await;
        let (name, contents) = match result {
            Ok(Ok(FileExportReply::Saved { name, contents })) => (name, contents),
            Ok(Err("NOT_FOUND")) => return failed(AppRequestErrorCode::NotFound),
            Ok(Err("CONFLICT")) => return failed(AppRequestErrorCode::Conflict),
            _ => return failed(AppRequestErrorCode::StorageUnavailable),
        };
        // An owner may save from a different terminal than the one showing
        // the offer. Close the prompt where it was presented, as for grants.
        let session = self
            .app_control()
            .validation_prompt_session(&request.operation_id)
            .unwrap_or(request.session_id);
        let _ = self
            .timeout_runtime_interaction(&session, &export_interaction_id(&request.operation_id))
            .await;
        LocalDaemonResponse::AppFileExport {
            operation_id: request.operation_id,
            name,
            contents_base64: STANDARD.encode(contents),
        }
    }

    /// The owner's answer: store the chosen files as grants, then close the
    /// prompt on every terminal.
    pub async fn grant_app_file(
        &self,
        owner: String,
        request: GrantAppFileRequest,
    ) -> LocalDaemonResponse {
        let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
        if request.files.is_empty() || request.files.len() > MAX_FILES {
            return failed(AppRequestErrorCode::InvalidRequest);
        }
        let mut files = Vec::with_capacity(request.files.len());
        for file in request.files {
            if file.contents_base64.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
                return failed(AppRequestErrorCode::LimitExceeded);
            }
            let Ok(contents) = STANDARD.decode(&file.contents_base64) else {
                return failed(AppRequestErrorCode::InvalidRequest);
            };
            files.push(GrantedFile {
                name: file.name,
                contents,
            });
        }
        let store = self.owned.durable_state_store.clone();
        let operation_id = request.operation_id.clone();
        let Ok(permit) = self.app_control().try_admit() else {
            return failed(AppRequestErrorCode::Busy);
        };
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.app_file_grant(FileGrantCommand::Grant {
                owner,
                operation_id,
                files,
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await;
        let pick = match result {
            Ok(Ok(Some(pick))) => pick,
            Ok(Err("NOT_FOUND")) => return failed(AppRequestErrorCode::NotFound),
            Ok(Err("CONFLICT")) => return failed(AppRequestErrorCode::Conflict),
            Ok(Err("INVALID_ARGUMENT")) => return failed(AppRequestErrorCode::InvalidRequest),
            _ => return failed(AppRequestErrorCode::StorageUnavailable),
        };
        // The prompt has no grant choice; close it now that it is answered,
        // in the session that shows it (the answer may come from another).
        let session = self
            .app_control()
            .validation_prompt_session(&pick.operation_id)
            .unwrap_or(request.session_id);
        let _ = self
            .timeout_runtime_interaction(&session, &interaction_id(&pick.operation_id))
            .await;
        LocalDaemonResponse::AppFileGranted {
            operation_id: pick.operation_id,
            files: pick.grants.len() as u32,
        }
    }
}

impl KernelRuntimeState {
    /// Protocol 1024: owner-initiated external file handoff (`drop` / `open_with`).
    /// Validates sanitized basenames + base64 byte budgets, admits copies through the
    /// durable external-file grant store, and returns opaque grant IDs usable by the App.
    pub async fn open_app_external_files(
        &self,
        owner: String,
        installation: String,
        generation: u64,
        active: bool,
        visible_in_room: bool,
        request: OpenAppExternalFilesRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        if !active {
            return Err(AppRequestErrorCode::NotFound);
        }
        if !visible_in_room {
            return Err(AppRequestErrorCode::Unauthorized);
        }
        if let Some(room_id) = request.session_id.as_deref() {
            let Ok(room) = self.owned.session_store.get_session(room_id) else {
                return Err(AppRequestErrorCode::Unauthorized);
            };
            let room_caller = self.room_member_user_id_in(room.owner_user_id(), &owner);
            if room.status() == crate::session::SessionStatus::Ended
                || room.owner_user_id() != room_caller
            {
                return Err(AppRequestErrorCode::Unauthorized);
            }
        }
        if request.files.is_empty() || request.files.len() > MAX_FILES {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let mut files = Vec::with_capacity(request.files.len());
        let mut total_bytes = 0usize;
        for file in request.files {
            if let Some(mime) = file.mime_type.as_deref() {
                if mime.is_empty() || mime.len() > 128 || mime.chars().any(char::is_control) {
                    return Err(AppRequestErrorCode::InvalidRequest);
                }
            }
            if file.contents_base64.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
                return Err(AppRequestErrorCode::LimitExceeded);
            }
            let contents = STANDARD
                .decode(&file.contents_base64)
                .map_err(|_| AppRequestErrorCode::InvalidRequest)?;
            if contents.len() > MAX_FILE_BYTES {
                return Err(AppRequestErrorCode::LimitExceeded);
            }
            total_bytes = total_bytes.saturating_add(contents.len());
            if total_bytes > MAX_TOTAL_BYTES {
                return Err(AppRequestErrorCode::LimitExceeded);
            }
            files.push(GrantedFile {
                name: file.name,
                contents,
            });
        }
        let _gesture = request.gesture;
        let store = self.owned.durable_state_store.clone();
        let inst = installation.clone();
        let permit = self.app_control().try_admit()?;
        let pick = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let caps = store
                .active_app_connection_capabilities(&owner, &inst)
                .map_err(|err| match err {
                    ActiveReleaseError::NotActive => AppRequestErrorCode::NotFound,
                    ActiveReleaseError::Untrusted
                    | ActiveReleaseError::Invalid
                    | ActiveReleaseError::IncompatibleContract => AppRequestErrorCode::Conflict,
                    ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                        AppRequestErrorCode::StorageUnavailable
                    }
                })?;
            if !caps
                .external_files
                .contains(&ExternalFileAccess::UserSelected)
            {
                return Err(AppRequestErrorCode::Conflict);
            }
            store
                .app_file_grant(FileGrantCommand::OpenExternal {
                    owner,
                    installation: inst,
                    generation,
                    files,
                    now_ms: crate::session::unix_epoch_ms(),
                })
                .map_err(|code| match code {
                    "INVALID_ARGUMENT" => AppRequestErrorCode::InvalidRequest,
                    "LIMIT_EXCEEDED" => AppRequestErrorCode::LimitExceeded,
                    "NOT_FOUND" => AppRequestErrorCode::NotFound,
                    "CONFLICT" => AppRequestErrorCode::Conflict,
                    _ => AppRequestErrorCode::StorageUnavailable,
                })?
                .ok_or(AppRequestErrorCode::StorageUnavailable)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        Ok(LocalDaemonResponse::AppExternalFilesOpened {
            installation_id: installation,
            operation_id: pick.operation_id,
            grant_ids: pick.grants,
        })
    }

    /// The owner ends an installation's file requests and the grants its App
    /// has not imported (all, or one request's). Their prompts close.
    pub async fn revoke_app_file_grants(
        &self,
        owner: String,
        installation: String,
        request: RevokeAppFileGrantsRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let command = FileGrantCommand::Revoke {
            owner,
            installation: installation.clone(),
            operation_id: request.operation_id,
            now_ms: crate::session::unix_epoch_ms(),
        };
        let permit = self.app_control().try_admit()?;
        let revoked = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.revoke_app_file_grants(command)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        for operation_id in &revoked.pending {
            if let Some(session) = self.app_control().validation_prompt_session(operation_id) {
                let _ = self
                    .timeout_runtime_interaction(&session, &interaction_id(operation_id))
                    .await;
            }
        }
        Ok(LocalDaemonResponse::AppFileGrantsRevoked {
            installation_id: installation,
            requests: revoked.requests,
            files: revoked.files,
        })
    }
}

fn pick_interaction(pick: &FilePick, names: &AppRequestNames) -> RuntimeInteraction {
    let copy = |key: &str, values: &[(&str, &str)]| names.copy("app_file_pick", key, values);
    let (title, ask) = if pick.multiple {
        ("title_many", "message_many")
    } else {
        ("title", "message")
    };
    let mut message = vec![copy(ask, &[])];
    if !pick.accept.is_empty() {
        message.push(copy("kinds", &[("kinds", pick.accept.join(", ").as_str())]));
    }
    message.push(copy("privacy", &[]));
    RuntimeInteraction::for_kernel_operation(
        interaction_id(&pick.operation_id),
        format!("file_pick:{}", pick.operation_id),
        copy(title, &[]),
        message.join("\n\n"),
        // Choosing needs the client's own file chooser (`GrantAppFile`), so a client's button opens
        // it; the kernel refuses this id as a reply.
        vec![
            RuntimeInteractionChoice::new(
                "choose_files",
                copy("choose", &[]),
                "choose_files",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new("decline", copy("decline", &[]), "deny", None),
        ],
    )
    .with_installation_id(pick.installation.clone())
}

fn export_interaction(export: &FileExport, names: &AppRequestNames) -> RuntimeInteraction {
    let copy = |key: &str, values: &[(&str, &str)]| names.copy("app_file_export", key, values);
    RuntimeInteraction::for_kernel_operation(
        export_interaction_id(&export.operation_id),
        format!("file_export:{}", export.operation_id),
        copy("title", &[]),
        copy(
            "message",
            &[
                ("file", export.name.as_str()),
                ("size", file_size(export.size).as_str()),
            ],
        ),
        // Saving needs the client to choose where the file goes (`SaveAppFileExport`), so a client's
        // button does that; the kernel refuses this id as a reply.
        vec![
            RuntimeInteractionChoice::new(
                "save_file",
                copy("save", &[]),
                "save_file",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new("decline", copy("decline", &[]), "deny", None),
        ],
    )
    .with_installation_id(export.installation.clone())
}

fn file_size(bytes: u64) -> String {
    match bytes {
        1 => "1 byte".to_owned(),
        0..=999 => format!("{bytes} bytes"),
        1_000..=999_999 => format!("{} KB", bytes.div_ceil(1_000)),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

#[cfg(test)]
mod card_tests {
    use super::*;
    use crate::durable_state::app_file_grants::PickState;

    #[test]
    fn file_cards_say_who_asks_for_what_on_which_machine_without_ids_or_commands() {
        let names = AppRequestNames {
            app: "Docs".into(),
            machine: "Desk".into(),
        };
        let mut pick = FilePick {
            operation_id: "file-pick-op1".into(),
            owner: "alice".into(),
            installation: "app_0123".into(),
            generation: 1,
            accept: vec![".md".into(), ".txt".into()],
            multiple: true,
            state: PickState::Pending,
            expires_ms: 1,
            grants: vec![],
        };
        let card = pick_interaction(&pick, &names);
        assert_eq!(card.title(), Some("Docs asks for files"));
        assert_eq!(card.message(), "Choose one or more files to share with Docs on Desk.\n\nIt takes these kinds: .md, .txt.\n\nDocs gets a copy. It does not see where the file is stored.");
        pick.accept.clear();
        pick.multiple = false;
        let card = pick_interaction(&pick, &names);
        assert_eq!(card.title(), Some("Docs asks for a file"));
        assert_eq!(card.message(), "Choose a file to share with Docs on Desk.\n\nDocs gets a copy. It does not see where the file is stored.");

        let mut export = FileExport {
            operation_id: "file-export-op2".into(),
            owner: "alice".into(),
            installation: "app_0123".into(),
            generation: 1,
            // The App chooses this name: what looks like a placeholder stays as it is.
            name: "{machine} notes.md".into(),
            size: 2_100,
            state: "pending".into(),
            expires_ms: 1,
        };
        let card = export_interaction(&export, &names);
        assert_eq!(card.title(), Some("Docs offers you a file"));
        assert_eq!(card.message(), "{machine} notes.md (3 KB) from Docs on Desk.\n\nSave file puts a copy on the device you are using.");
        for (bytes, text) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (999, "999 bytes"),
            (2_500_000, "2.5 MB"),
        ] {
            export.size = bytes;
            assert!(export_interaction(&export, &names).message().contains(text));
        }
    }
}
