// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel voice requests: spoken output, hidden-agent answer synthesis, and capability discovery.
use super::*;
use crate::history::HistoryEvent;
use crate::local::{VoiceCapabilityProvider, VoiceCommand, VoiceResult};
use crate::voice::VoiceProvider;

impl KernelRuntimeState {
    pub async fn voice_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        owner: &str,
        command: VoiceCommand,
    ) -> Result<VoiceResult, DaemonError> {
        let provider = self.owned.voice.selected_service();
        let remote = provider != VoiceProvider::Local;
        let _vault_unlock = match &command {
            VoiceCommand::SpeakText { context, .. } if remote => {
                if let Some(context) = context {
                    let session = self.owned.session_store.get_session(&context.session_id)?;
                    if !self.acts_for_room_owner(&session, owner) {
                        return Err(DaemonError::RelayTransport {
                            operation: "voice",
                            code: "voice_context_invalid".into(),
                            message: "Voice can only open a Vault prompt in your own Room.".into(),
                            retryable: false,
                        });
                    }
                }
                Some(
                    self.ensure_vault_unlocked_for_command_context(
                        command_context,
                        context.as_ref().map(|context| context.session_id.as_str()),
                        context.as_ref().map(|context| context.agent_id.as_str()),
                        "voice",
                    )
                    .await
                    .map_err(|_| DaemonError::RelayTransport {
                        operation: "voice",
                        code: "voice_vault_locked".into(),
                        message: "Unlock your kernel's Vault, then try speaking again.".into(),
                        retryable: false,
                    })?,
                )
            }
            VoiceCommand::SpeakAgentAnswer {
                session_id,
                agent_id,
                ..
            } if remote => {
                let session = self.owned.session_store.get_session(session_id)?;
                if !self.acts_for_room_owner(&session, owner) {
                    return Err(DaemonError::RelayTransport {
                        operation: "voice",
                        code: "voice_context_invalid".into(),
                        message: "Voice can only open a Vault prompt in your own Room.".into(),
                        retryable: false,
                    });
                }
                Some(
                    self.ensure_vault_unlocked_for_command_context(
                        command_context,
                        Some(session_id.as_str()),
                        Some(agent_id.as_str()),
                        "voice",
                    )
                    .await
                    .map_err(|_| DaemonError::RelayTransport {
                        operation: "voice",
                        code: "voice_vault_locked".into(),
                        message: "Unlock your kernel's Vault, then try speaking again.".into(),
                        retryable: false,
                    })?,
                )
            }
            _ => None,
        };

        // Resolve Vault configuration after any interactive unlock wait.
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;

        if let VoiceCommand::RecordOwnerVoice { .. } | VoiceCommand::DeleteOwnerVoice = &command {
            self.set_owner_voice(owner, &command).await?;
        }

        let status_result = |status| VoiceResult::Status {
            status: Box::new(status),
        };
        let mut result = match command {
            VoiceCommand::Status
            | VoiceCommand::RecordOwnerVoice { .. }
            | VoiceCommand::DeleteOwnerVoice => {
                Ok(status_result(self.owned.voice.status(owner, Some(&config))))
            }
            VoiceCommand::DownloadModel => Ok(status_result(
                self.owned.voice.download_model(owner, Some(&config))?,
            )),
            VoiceCommand::SetService { service } => Ok(status_result(
                self.owned
                    .voice
                    .set_service(owner, service, Some(&config))?,
            )),
            VoiceCommand::ClearService => Ok(status_result(
                self.owned.voice.clear_service(owner, Some(&config))?,
            )),
            VoiceCommand::SetVoice { voice } => Ok(status_result(self.owned.voice.set_voice(
                owner,
                voice,
                Some(&config),
            )?)),
            VoiceCommand::SetLiveVoice { live_voice } => {
                let status = self
                    .owned
                    .voice
                    .set_live_voice(owner, live_voice, Some(&config))?;
                self.owned.calls.clear_call_no_voice_reasons();
                Ok(status_result(status))
            }
            VoiceCommand::SetTalkLiveVoice { live_voice } => Ok(status_result(
                self.owned
                    .voice
                    .set_talk_live_voice(owner, live_voice, Some(&config))?,
            )),
            VoiceCommand::SetLanguage { language } => Ok(status_result(
                self.owned
                    .voice
                    .set_language(owner, language, Some(&config))?,
            )),
            VoiceCommand::SpeakText { text, raw, .. } => {
                let ready = self
                    .owned
                    .voice
                    .speak_text_with_provider(owner, &text, raw, Some(config), provider)
                    .await?;
                Ok(VoiceResult::UtteranceReady {
                    utterance_id: ready.utterance_id,
                    spoken_text: ready.spoken_text,
                    sample_rate_hz: ready.sample_rate_hz,
                    total_bytes: ready.total_bytes,
                    truncated: ready.truncated,
                })
            }
            VoiceCommand::SpeakAgentAnswer {
                session_id,
                agent_id,
                prompt_id,
            } => {
                let session = self.owned.session_store.get_session(&session_id)?;
                if !self.acts_for_room_owner(&session, owner) {
                    return Err(DaemonError::RelayTransport {
                        operation: "voice",
                        code: "voice_context_invalid".into(),
                        message: "Voice can only read answers from your own Room.".into(),
                        retryable: false,
                    });
                }
                let answer_text =
                    self.latest_agent_answer_text(&session_id, &agent_id, prompt_id.as_deref())?;
                let ready = self
                    .owned
                    .voice
                    .speak_text_with_provider(owner, &answer_text, false, Some(config), provider)
                    .await?;
                Ok(VoiceResult::UtteranceReady {
                    utterance_id: ready.utterance_id,
                    spoken_text: ready.spoken_text,
                    sample_rate_hz: ready.sample_rate_hz,
                    total_bytes: ready.total_bytes,
                    truncated: ready.truncated,
                })
            }
            VoiceCommand::ReadAudioChunk {
                utterance_id,
                offset,
            } => {
                let chunk = self
                    .owned
                    .voice
                    .read_audio_chunk(owner, &utterance_id, offset)?;
                Ok(VoiceResult::AudioChunk {
                    utterance_id: chunk.utterance_id,
                    offset: chunk.offset,
                    pcm_base64: chunk.pcm_base64,
                    eof: chunk.eof,
                })
            }
            VoiceCommand::CancelSpeak { utterance_id } => {
                let cancelled = self
                    .owned
                    .voice
                    .cancel_speak(owner, utterance_id.as_deref());
                Ok(VoiceResult::Cancelled {
                    utterance_id: cancelled,
                })
            }
            VoiceCommand::Capabilities => {
                let owner_owned = owner.to_string();
                let voice = self.owned.voice.clone();
                let dictation = self.owned.dictation.clone();
                let providers = tokio::task::spawn_blocking(move || {
                    crate::voice_capabilities::VOICE_PROVIDERS
                        .iter()
                        .map(|descriptor| {
                            let configured = is_voice_provider_configured(
                                &owner_owned,
                                descriptor.id,
                                &voice,
                                &dictation,
                                &config,
                            );
                            VoiceCapabilityProvider::from_descriptor(
                                descriptor,
                                &owner_owned,
                                configured,
                            )
                        })
                        .collect()
                })
                .await
                .map_err(|_| DaemonError::RelayTransport {
                    operation: "voice",
                    code: "voice_capabilities_failed".into(),
                    message: "Could not inspect configured voice providers. Try again.".into(),
                    retryable: true,
                })?;
                Ok(VoiceResult::Capabilities { providers })
            }
            VoiceCommand::BindAppProvider {
                installation_id,
                provider_id,
            } => {
                crate::voice_capabilities::bindings::validate_installation_id(&installation_id)?;
                let canonical_provider =
                    crate::voice_capabilities::bindings::validate_provider_id(&provider_id)?;
                let owner_owned = owner.to_string();
                let capabilities = self
                    .app_connection_capabilities(owner, &installation_id)
                    .await;
                let install_owned = installation_id.clone();
                let voice = self.owned.voice.clone();
                let dictation = self.owned.dictation.clone();
                tokio::task::spawn_blocking(move || {
                    if !is_voice_provider_configured(
                        &owner_owned,
                        canonical_provider,
                        &voice,
                        &dictation,
                        &config,
                    ) {
                        return Err(DaemonError::RelayTransport {
                            operation: "voice",
                            code: "voice_provider_unconfigured".into(),
                            message: format!(
                                "Configure `{canonical_provider}` in Settings -> Voice before binding it to an App."
                            ),
                            retryable: false,
                        });
                    }
                    let capabilities = capabilities.map_err(|error| DaemonError::RelayTransport {
                        operation: "voice",
                        code: "voice_installation_unavailable".into(),
                        message: "Could not read the active App. Check that it is installed and enabled, then try again.".into(),
                        retryable: matches!(error, crate::local::AppRequestErrorCode::StorageUnavailable),
                    })?;
                    let plan = crate::voice_capabilities::app_voice_setup_plan(&capabilities);
                    if !plan.matching_provider_ids.iter().any(|id| id == canonical_provider) {
                        return Err(DaemonError::RelayTransport {
                            operation: "voice",
                            code: "voice_provider_incompatible".into(),
                            message: "Choose a provider matching this App's declared voice capabilities.".into(),
                            retryable: false,
                        });
                    }
                    voice
                        .app_bindings()
                        .bind(&owner_owned, &install_owned, canonical_provider)
                })
                .await
                .map_err(|_| DaemonError::RelayTransport {
                    operation: "voice",
                    code: "voice_binding_save_failed".into(),
                    message: "Could not save App voice provider binding. Try again.".into(),
                    retryable: true,
                })??;
                Ok(VoiceResult::AppProviderBound {
                    installation_id,
                    provider_id: canonical_provider.to_string(),
                })
            }
        }?;
        if let VoiceResult::Status { status } = &mut result {
            let voice = self.owned.calls.owner_voice();
            status.owner_voice = voice.map(|voice| voice.status(owner));
        }
        Ok(result)
    }

    /// Row 1409: records or deletes how the person sounds on calls from their own number.
    async fn set_owner_voice(
        &self,
        owner: &str,
        command: &VoiceCommand,
    ) -> Result<(), DaemonError> {
        let Some(voice) = self.owned.calls.owner_voice().cloned() else {
            return Err(DaemonError::RelayTransport {
                operation: "voice",
                code: "owner_voice_unavailable".into(),
                message:
                    "Only a phone with local speech recognition can recognise your voice on calls."
                        .into(),
                retryable: false,
            });
        };
        if let VoiceCommand::RecordOwnerVoice { upload_id } = command {
            let recording = self.owned.dictation.take_recording(owner, upload_id)?;
            return voice.set_up(owner, recording).await;
        }
        let owner = owner.to_string();
        tokio::task::spawn_blocking(move || voice.delete(&owner))
            .await
            .map_err(|error| DaemonError::RelayTransport {
                operation: "voice",
                code: "owner_voice_not_deleted".into(),
                message: format!("Your voice could not be deleted: {error}. Try again."),
                retryable: true,
            })?
    }

    /// Where a prompt the person submitted stands: still queued or running, answered, or ended with no answer.
    pub fn completed_prompt_answer(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<PromptAnswer, DaemonError> {
        let events = self
            .owned
            .operational_history_store
            .completed_prompt_output(session_id, agent_id, Some(prompt_id))?;
        if let Some(text) = extract_latest_provider_output(&events) {
            return Ok(PromptAnswer::Answered(text));
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let pending = session
            .active_prompt_for_agent(agent_id)
            .is_some_and(|prompt| prompt.id() == prompt_id)
            || session
                .queued_prompts_for_agent(agent_id)
                .is_some_and(|queue| queue.iter().any(|prompt| prompt.id() == prompt_id));
        if pending {
            return Ok(PromptAnswer::Pending);
        }
        // The turn ended without completing (stopped, refused, out of usage): what it wrote says why.
        let written = self
            .owned
            .operational_history_store
            .prompt_output(session_id, agent_id, prompt_id)?;
        Ok(PromptAnswer::EndedWithoutAnswer {
            last_words: extract_latest_provider_output(&written),
        })
    }

    /// The name of the agent a person wants to talk with, once the Room is known to be theirs.
    pub fn voice_conversation_agent_name(
        &self,
        owner: &str,
        target: &crate::local::VoiceConversationTarget,
    ) -> Result<String, DaemonError> {
        use crate::voice::conversation::conversation_error;
        let session = self.owned.session_store.get_session(&target.session_id)?;
        if !self.acts_for_room_owner(&session, owner) {
            return Err(conversation_error(
                "voice_conversation_not_yours",
                "You can only talk with agents in your own Rooms.",
            ));
        }
        self.voice_agent_name(target).ok_or_else(|| {
            conversation_error(
                "voice_conversation_agent_missing",
                "That agent is no longer in the Room. Choose another agent and press Talk again.",
            )
        })
    }

    /// The name of `target`'s agent when it is in that Room. For an Assistant thread, returns
    /// the Assistant's current name so Talk always shows whom the person chose (even after renames).
    pub fn voice_agent_name(
        &self,
        target: &crate::local::VoiceConversationTarget,
    ) -> Option<String> {
        let agent = self
            .owned
            .agent_store
            .get_agent(&target.agent_id)
            .ok()
            .filter(|agent| agent.session_id() == target.session_id)?;
        if let Ok(session) = self.owned.session_store.get_session(&target.session_id) {
            if let Some(assistant) = session.assistant() {
                let name = assistant.name.trim();
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
        Some(agent.alias().unwrap_or(agent.agent_ref()).to_owned())
    }

    pub fn voice_conversations(&self) -> &Arc<crate::voice::conversation::VoiceConversations> {
        &self.owned.voice_conversations
    }

    /// Mirrors one live-voice conversation caption into the focused agent's pane history and live
    /// terminal stream so spoken turns appear live in the pane alongside typed turns.
    #[allow(clippy::too_many_arguments)]
    pub fn record_voice_conversation_caption(
        &self,
        session_id: &str,
        agent_id: &str,
        conversation_id: &str,
        turn_prompt_id: &str,
        line: u64,
        speaker: crate::local::VoiceCaptionSpeaker,
        full_text: &str,
        delta_text: &str,
    ) {
        if full_text.trim().is_empty() {
            return;
        }
        let merge_key = format!("voice:{conversation_id}:{line}");
        let provider_run_id = format!("voice:{conversation_id}");
        let (kind, entry) = match speaker {
            crate::local::VoiceCaptionSpeaker::Person => {
                let mut entry = crate::history::SessionHistoryEntry::user_prompt(
                    session_id,
                    "voice-conversation",
                    agent_id,
                    full_text,
                );
                entry.merge_key = Some(merge_key.clone());
                (crate::terminal::TerminalOutputKind::PromptEcho, entry)
            }
            crate::local::VoiceCaptionSpeaker::Voice => (
                crate::terminal::TerminalOutputKind::ProviderOutput,
                crate::history::SessionHistoryEntry::provider_output(
                    session_id,
                    &provider_run_id,
                    Some(agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    Some(merge_key.clone()),
                    full_text,
                ),
            ),
        };
        let stored = self.owned.upsert_operational_history_row_with_prompt(
            &entry,
            &merge_key,
            Some(turn_prompt_id),
        );
        if delta_text.is_empty() {
            return;
        }
        self.owned.fan_out_terminal_outputs(
            session_id,
            vec![
                super::prompt_transcript_owned_state::TerminalOutputBatchAppend {
                    provider_run_id,
                    agent_id: Some(agent_id.to_owned()),
                    kind,
                    merge_key: Some(merge_key),
                    sequence: stored.map(|event| event.sequence),
                    prompt: None,
                    bytes: delta_text.as_bytes().to_vec(),
                },
            ],
        );
    }

    /// Marks one mirrored live-voice turn as completed so the pane clears its live writing badge
    /// once the agent finishes speaking or the live talk ends.
    pub fn settle_voice_conversation_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        conversation_id: &str,
        turn_prompt_id: &str,
    ) {
        let provider_run_id = format!("voice:{conversation_id}");
        let settled_at_ms = crate::session::unix_epoch_ms();
        if let Err(error) = self
            .owned
            .operational_history_store
            .append_prompt_settlement(
                self.owned.history_archive_enabled(),
                session_id,
                agent_id,
                turn_prompt_id,
                Some(&provider_run_id),
                settled_at_ms,
                "completed",
                None,
            )
        {
            crate::logging::warn_with_fields(
                "daemon.history",
                "failed to persist voice turn settlement history event",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": turn_prompt_id,
                    "error": error.to_string(),
                }),
            );
            self.owned.record_internal_notice(
                session_id,
                Some(&provider_run_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(session_id),
                "Voice turn finished, but its settlement could not be saved in history.",
            );
        }
        let recipients = self
            .owned
            .attachment_store
            .list_session_attachment_ids(session_id);
        let recipients =
            self.owned
                .agent_trace_recipient_attachment_ids(session_id, Some(agent_id), recipients);
        let recipients =
            self.owned
                .with_metaagent_trace_recipient_ids(session_id, Some(agent_id), recipients);
        self.owned
            .terminal_stream
            .record_assistant_message_completion(
                session_id,
                &provider_run_id,
                Some(agent_id),
                recipients,
                turn_prompt_id,
                settled_at_ms,
            );
    }

    pub fn dictation_service(&self) -> Arc<crate::dictation::DictationService> {
        Arc::clone(&self.owned.dictation)
    }

    pub fn voice_service(&self) -> Arc<crate::voice::VoiceService> {
        Arc::clone(&self.owned.voice)
    }

    pub fn credential_vault_config(&self) -> crate::config::UserCredentialVaultConfig {
        self.owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault
    }

    fn latest_agent_answer_text(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) -> Result<String, DaemonError> {
        let events = self
            .owned
            .operational_history_store
            .completed_prompt_output(session_id, agent_id, prompt_id)?;
        extract_latest_provider_output(&events).ok_or_else(|| DaemonError::RelayTransport {
            operation: "voice",
            code: "voice_answer_missing".into(),
            message: "No completed agent answer was found to speak.".into(),
            retryable: false,
        })
    }
}

/// Where one submitted prompt stands.
pub enum PromptAnswer {
    Pending,
    Answered(String),
    EndedWithoutAnswer { last_words: Option<String> },
}

fn extract_latest_provider_output(events: &[HistoryEvent]) -> Option<String> {
    let target_index = events.iter().rposition(|event| {
        event
            .content
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty())
    })?;
    let target = &events[target_index];
    let target_merge_key = target.metadata.get("merge_key").and_then(|v| v.as_str());
    let mut start = target_index;
    while start > 0 {
        let prev = &events[start - 1];
        let prev_merge_key = prev.metadata.get("merge_key").and_then(|v| v.as_str());
        if prev.provider_run_id != target.provider_run_id || prev_merge_key != target_merge_key {
            break;
        }
        start -= 1;
    }
    let mut combined = String::new();
    for event in &events[start..=target_index] {
        if let Some(chunk) = event.content.as_deref() {
            combined.push_str(chunk);
        }
    }
    let trimmed = combined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_voice_provider_configured(
    owner: &str,
    provider_id: &str,
    voice: &crate::voice::VoiceService,
    dictation: &crate::dictation::DictationService,
    vault: &crate::config::UserCredentialVaultConfig,
) -> bool {
    match provider_id {
        "local-piper" => voice.local_model_ready(owner),
        "local-whisper" => dictation.model_ready(),
        other => {
            let resolver = crate::voice_capabilities::KernelVaultKeyResolver;
            use crate::voice_capabilities::VaultKeyResolver as _;
            resolver.resolve_key(owner, other, Some(vault)).is_ok()
        }
    }
}
