//! Kernel voice requests: spoken output, hidden-agent answer synthesis, and capability discovery.
use super::*;
use crate::history::{HistoryEvent, HistoryEventKind, HistoryEventQuery};
use crate::local::{VoiceCapabilityProvider, VoiceCommand, VoiceResult};
use crate::voice::VoiceProvider;

impl KernelRuntimeState {
    pub(crate) async fn voice_request(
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

        match command {
            VoiceCommand::Status => Ok(VoiceResult::Status {
                status: self.owned.voice.status(owner, Some(&config)),
            }),
            VoiceCommand::DownloadModel => Ok(VoiceResult::Status {
                status: self.owned.voice.download_model(owner, Some(&config))?,
            }),
            VoiceCommand::SetService { service } => Ok(VoiceResult::Status {
                status: self
                    .owned
                    .voice
                    .set_service(owner, service, Some(&config))?,
            }),
            VoiceCommand::ClearService => Ok(VoiceResult::Status {
                status: self.owned.voice.clear_service(owner, Some(&config))?,
            }),
            VoiceCommand::SetVoice { voice } => Ok(VoiceResult::Status {
                status: self.owned.voice.set_voice(owner, voice, Some(&config))?,
            }),
            VoiceCommand::SetLanguage { language } => Ok(VoiceResult::Status {
                status: self
                    .owned
                    .voice
                    .set_language(owner, language, Some(&config))?,
            }),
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
                            VoiceCapabilityProvider::from_descriptor(descriptor, configured)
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
        }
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
            .query_events(HistoryEventQuery {
                session_id: Some(session_id.to_string()),
                agent_id: Some(agent_id.to_string()),
                before_sequence: Some(i64::MAX as u64),
                limit: Some(128),
                ..Default::default()
            })?;
        extract_latest_provider_output(&events, prompt_id).ok_or_else(|| {
            DaemonError::RelayTransport {
                operation: "voice",
                code: "voice_answer_missing".into(),
                message: "No completed agent answer was found to speak.".into(),
                retryable: false,
            }
        })
    }
}

fn extract_latest_provider_output(
    events: &[HistoryEvent],
    prompt_id: Option<&str>,
) -> Option<String> {
    let target_index = events.iter().rposition(|event| {
        event.kind == HistoryEventKind::ProviderOutput
            && event
                .content
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            && prompt_id.is_none_or(|wanted| event.prompt_id.as_deref() == Some(wanted))
    })?;
    let target = &events[target_index];
    let target_merge_key = target.metadata.get("merge_key").and_then(|v| v.as_str());
    let mut start = target_index;
    while start > 0 {
        let prev = &events[start - 1];
        let prev_merge_key = prev.metadata.get("merge_key").and_then(|v| v.as_str());
        if prev.kind != HistoryEventKind::ProviderOutput
            || prev.provider_run_id != target.provider_run_id
            || prev_merge_key != target_merge_key
            || (prompt_id.is_some() && prev.prompt_id != target.prompt_id)
        {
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
