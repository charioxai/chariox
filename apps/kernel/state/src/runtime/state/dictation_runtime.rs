// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
        let wants_hints = needs_resolution
            && (provider == crate::local::DictationProvider::Openai
                || (self.owned.dictation.model_ready() && !self.owned.dictation.uses_parakeet()));
        let hints = if wants_hints {
            self.dictation_name_hints(owner).await
        } else {
            Vec::new()
        };
        let done = self
            .owned
            .dictation
            .handle_with_resolution_and_hints(
                owner,
                command,
                Some(config),
                provider,
                auto_selected,
                from_device_screen,
                hints,
            )
            .await;
        if let (Some(mobile_data), Ok(_)) = (watched, &done) {
            let state = self.clone();
            tokio::spawn(async move { state.watch_better_download(mobile_data).await });
        }
        done
    }

    /// Collects bounded, sanitized vocabulary names for `owner` at dictation time:
    /// Chariox, installed Apps, most recently used agents/Assistants and Rooms, and Contacts
    /// (names only; never numbers, mail addresses or logs).
    pub async fn dictation_name_hints(&self, owner: &str) -> Vec<String> {
        let store = self.durable_state_store().clone();
        let owner_owned = owner.to_owned();
        let apps = tokio::task::spawn_blocking(move || {
            let mut names = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                let page = store.list_app_installations_without_copies(
                    &owner_owned,
                    cursor.as_deref(),
                    100,
                );
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                let page = store.list_app_installations(&owner_owned, cursor.as_deref(), 100);
                let Ok(page) = page else {
                    break;
                };
                for inst in page.installations {
                    if let Some(display_name) =
                        inst.active.and_then(|active| active.release.display_name)
                    {
                        names.push(display_name);
                    }
                }
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            names.sort();
            names
        })
        .await
        .unwrap_or_default();

        let mut agent_entries: Vec<(u64, String)> = self
            .list_agents()
            .into_iter()
            .filter(|agent| self.same_owner(agent.owner_user_id(), owner) && !agent.archived())
            .filter_map(|agent| {
                let name = agent.alias()?.to_owned();
                let recency = agent
                    .last_prompt_sent_at_ms()
                    .unwrap_or(0)
                    .max(agent.last_activity_at_ms());
                Some((recency, name))
            })
            .collect();

        let mut room_entries: Vec<(u64, String)> = Vec::new();
        for session in self.list_sessions_for_read() {
            if !self.acts_for_room_owner(&session, owner)
                || session.status() == crate::session::SessionStatus::Ended
            {
                continue;
            }
            let recency = session
                .last_prompt_sent_at_ms()
                .unwrap_or(0)
                .max(session.last_used_at_ms().unwrap_or(0))
                .max(session.last_activity_at_ms());
            if let Some(assistant) = session.assistant() {
                agent_entries.push((recency, assistant.name.clone()));
            }
            if let Some(alias) = session.alias() {
                room_entries.push((recency, alias.to_owned()));
            }
        }
        agent_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        room_entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let contacts = self
            .contacts_for_names()
            .await
            .map(|shown| {
                shown
                    .people()
                    .iter()
                    .map(|person| person.details.name.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        crate::dictation::hints::collect_names(crate::dictation::hints::DictationNameSources {
            apps,
            agents: agent_entries.into_iter().map(|(_, name)| name).collect(),
            rooms: room_entries.into_iter().map(|(_, name)| name).collect(),
            contacts,
        })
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
