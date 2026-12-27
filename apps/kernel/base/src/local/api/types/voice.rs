// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel voice: spoken output (text-to-speech) and voice capability discovery.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceContext {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceCommand {
    /// Returns voice configuration and local model availability without starting a download.
    Status,
    /// Starts or resumes the pinned local Piper runtime + voice model download.
    DownloadModel,
    /// Selects the speech output service for this kernel; cloud keys use the Vault.
    SetService {
        service: crate::device_shared::voice_types::VoiceProvider,
    },
    /// Disables spoken output until a service is selected again.
    ClearService,
    /// Selects a per-owner voice id (`None` resets to the provider default).
    SetVoice { voice: Option<String> },
    /// Selects a per-owner ISO 639-1 language code (`None` resets to default).
    SetLanguage { language: Option<String> },
    /// Sets the person's live voice choice for phone calls (row 1053).
    SetLiveVoice {
        live_voice: crate::voice_capabilities::LiveVoiceSettings,
    },
    /// Sets the person's live voice choice for Talk conversations (row 2518).
    SetTalkLiveVoice {
        live_voice: crate::voice_capabilities::LiveVoiceSettings,
    },
    /// Synthesizes text (stripped to spoken prose unless `raw` is true) and buffers PCM chunks.
    SpeakText {
        text: String,
        #[serde(default)]
        raw: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<VoiceContext>,
    },
    /// Reads an agent's latest settled answer from kernel history (even if hidden) and synthesizes it.
    SpeakAgentAnswer {
        session_id: String,
        agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_id: Option<String>,
    },
    /// Reads the next bounded mono s16le PCM chunk from a buffered utterance.
    ReadAudioChunk { utterance_id: String, offset: u64 },
    /// Cancels and discards a buffered utterance (or all utterances for this owner when omitted).
    CancelSpeak {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        utterance_id: Option<String>,
    },
    /// Records how the person sounds, from a recording sent with `DictationCommand::AppendAudio`, so their assistant
    /// notices a call from their number with another voice. Kept on this machine only; the recording is not kept.
    RecordOwnerVoice { upload_id: String },
    /// Deletes what `RecordOwnerVoice` kept and turns the check off.
    DeleteOwnerVoice,
    /// Lists registered voice providers, their `listen`/`speak`/`duplex` capability tags, and configured state.
    Capabilities,
    /// Binds a configured voice provider to a specific App installation without mutating global TTS.
    BindAppProvider {
        installation_id: String,
        provider_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceRequest {
    pub command: VoiceCommand,
}

impl VoiceRequest {
    /// Non-secret speech-output settings commands an agent may execute through the owner's tool seam.
    /// Audio synthesis, playback, App bindings, and Vault secret operations stay with the person.
    pub fn open_to_agents(&self) -> bool {
        matches!(
            self.command,
            VoiceCommand::Status
                | VoiceCommand::DownloadModel
                | VoiceCommand::SetService { .. }
                | VoiceCommand::ClearService
                | VoiceCommand::SetVoice { .. }
                | VoiceCommand::SetLanguage { .. }
                | VoiceCommand::SetLiveVoice { .. }
                | VoiceCommand::SetTalkLiveVoice { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceCapabilityProvider {
    pub id: String,
    pub display_name: String,
    /// The Vault entry that holds the person's key for this service (`None` for services on this machine).
    pub vault_key: Option<String>,
    pub capabilities: Vec<chariox_app_package::VoiceCapability>,
    pub local: bool,
    pub configured: bool,
}

impl VoiceCapabilityProvider {
    pub fn from_descriptor(
        descriptor: &crate::voice_capabilities::VoiceProviderDescriptor,
        owner_id: &str,
        configured: bool,
    ) -> Self {
        Self {
            id: descriptor.id.to_string(),
            display_name: descriptor.display_name.to_string(),
            vault_key: (!descriptor.local)
                .then(|| crate::voice_capabilities::duplex_vault_key(owner_id, descriptor.id)),
            capabilities: descriptor.capabilities.to_vec(),
            local: descriptor.local,
            configured,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceResult {
    Status {
        status: Box<crate::device_shared::voice_types::VoiceStatus>,
    },
    UtteranceReady {
        utterance_id: String,
        spoken_text: String,
        sample_rate_hz: u32,
        total_bytes: u64,
        truncated: bool,
    },
    AudioChunk {
        utterance_id: String,
        offset: u64,
        pcm_base64: String,
        eof: bool,
    },
    Cancelled {
        utterance_id: Option<String>,
    },
    Capabilities {
        providers: Vec<VoiceCapabilityProvider>,
    },
    AppProviderBound {
        installation_id: String,
        provider_id: String,
    },
}
