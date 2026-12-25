//! Kernel dictation requests; the service owns the model, uploads and transcription.
use super::*;
use crate::local::{DictationCommand, DictationResult};

/// How often a large download looks at the network: about 10 MB on a fast mobile connection.
pub const LOOK_AT_THE_NETWORK: std::time::Duration = std::time::Duration::from_secs(2);

impl KernelRuntimeState {
    pub async fn dictation_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        owner: &str,
        command: DictationCommand,
        from_device_screen: bool,
    ) -> Result<DictationResult, DaemonError> {
        let from_this_device = command_context.same_computer
            || command_context.source == crate::runtime::command::KernelCommandSource::LocalCli
            || command_context
                .caller
                .public_key_thumbprint
                .as_deref()
                .is_some_and(|thumbprint| {
                    self.device_services()
                        .is_device_screen_thumbprint(thumbprint)
                });
        if let DictationCommand::DownloadBetterModel { mobile_data: false } = &command {
            if self.device_services().over_mobile_data().await != Some(false) {
                return Err(DaemonError::RelayTransport {
                    operation: "dictation",
                    code: "dictation_mobile_data".into(),
                    message: "This phone is not on Wi-Fi. Connect to Wi-Fi, or allow the download over mobile data."
                        .into(),
                    retryable: true,
                });
            }
        }
        let watched = match &command {
            DictationCommand::DownloadBetterModel { mobile_data }
                if !self.owned.dictation.better_model_is_downloading() =>
            {
                Some(*mobile_data)
            }
            _ => None,
        };
        let check_muted = match &command {
            DictationCommand::AppendAudio { offset: 0, .. } => from_this_device,
            DictationCommand::TranscribePartial { upload_id, .. }
            | DictationCommand::Transcribe { upload_id, .. } => {
                from_this_device || self.owned.dictation.upload_is_silent(owner, upload_id)
            }
            _ => false,
        };
        if check_muted && self.device_services().default_input_muted().await == Some(true) {
            if let DictationCommand::Transcribe { upload_id, .. } = &command {
                self.owned.dictation.discard_upload(owner, upload_id);
            }
            return Err(DaemonError::RelayTransport {
                operation: "dictation",
                code: "dictation_mic_muted".into(),
                message: "Microphone is muted. Unmute it, then dictate again.".into(),
                retryable: true,
            });
        }
        let needs_resolution = matches!(
            command,
            DictationCommand::Transcribe { .. } | DictationCommand::TranscribePartial { .. }
        );
        let (provider, auto_selected) = if needs_resolution {
            let initial_vault = self
                .owned
                .config_projection
                .snapshot()
                .user_config
                .credential_vault;
            self.owned
                .dictation
                .resolved_service(owner, Some(&initial_vault))
        } else {
            (self.owned.dictation.selected_service(), false)
        };
        let remote = provider != crate::local::DictationProvider::Local;
        let _vault_unlock = if let DictationCommand::Transcribe { context, .. } = &command {
            if remote && !auto_selected {
                if let Some(context) = context {
                    let session = self.owned.session_store.get_session(&context.session_id)?;
                    if !self.acts_for_room_owner(&session, owner) {
                        return Err(DaemonError::RelayTransport {
                            operation: "dictation",
                            code: "dictation_context_invalid".into(),
                            message: "Dictation can only open a Vault prompt in your own Room."
                                .into(),
                            retryable: false,
                        });
                    }
                }
                Some(
                    self.ensure_vault_unlocked_for_command_context(
                        command_context,
                        context.as_ref().map(|context| context.session_id.as_str()),
                        context.as_ref().map(|context| context.agent_id.as_str()),
                        "dictation",
                    )
                    .await
                    .map_err(|_| DaemonError::RelayTransport {
                        operation: "dictation",
                        code: "dictation_vault_locked".into(),
                        message: "Unlock your kernel's Vault, then try dictation again.".into(),
                        retryable: false,
                    })?,
                )
            } else {
                None
            }
        } else {
            None
        };
        // Unlock can wait for human input; resolve the Vault configuration only after that wait.
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        let done = self
            .owned
            .dictation
            .handle_with_resolution(
                owner,
                command,
                Some(config),
                provider,
                auto_selected,
                from_device_screen,
            )
            .await;
        if let (Some(mobile_data), Ok(_)) = (watched, &done) {
            let state = self.clone();
            tokio::spawn(async move { state.watch_better_download(mobile_data).await });
        }
        done
    }

    /// Ends the download when the phone leaves Wi-Fi, if the person did not agree to mobile data, and when a call needs
    /// the line. What was fetched stays.
    pub async fn watch_better_download(&self, mobile_data: bool) {
        while self.owned.dictation.better_model_is_downloading() {
            if self.owned.calls.call_open() {
                self.owned.dictation.stop_better_download(
                    "The download stopped for a call. Start it again to go on.",
                );
            } else if !mobile_data && self.device_services().over_mobile_data().await == Some(true)
            {
                self.owned.dictation.stop_better_download(
                    "The download stopped because the phone left Wi-Fi. Start it again to go on.",
                );
            }
            tokio::time::sleep(LOOK_AT_THE_NETWORK).await;
        }
    }
}
