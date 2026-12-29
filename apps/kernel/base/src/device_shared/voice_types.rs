// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::voice_capabilities::LiveVoiceSettings;

/// Speech synthesis backend selected for the kernel.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    #[default]
    Local,
    Openai,
    Elevenlabs,
}

impl VoiceProvider {
    /// The service's id on the wire.
    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Openai => "openai",
            Self::Elevenlabs => "elevenlabs",
        }
    }
}

/// Vault credential state for the selected voice service (metadata only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceKeyState {
    NotRequired,
    Locked,
    Missing,
    Saved,
}

/// Download and readiness state for the local Piper runtime and active voice model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VoiceModelState {
    NotDownloaded,
    Downloading {
        received_bytes: u64,
        total_bytes: u64,
    },
    Ready,
    Failed {
        reason: String,
    },
}

/// Status snapshot for kernel voice configuration and local model availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceStatus {
    pub configured: bool,
    pub key_state: VoiceKeyState,
    pub service: VoiceProvider,
    pub vault_key: Option<String>,
    pub model_id: String,
    pub model_size_bytes: u64,
    pub model: VoiceModelState,
    pub voice: Option<String>,
    pub language: Option<String>,
    pub local_supported: bool,
    /// The person's live voice choice for phone calls.
    pub live_voice: LiveVoiceSettings,
    /// The person's live voice choice for Talk conversations.
    pub talk_live_voice: LiveVoiceSettings,
    /// The person's own voice on calls from their number; `None` on a machine that cannot check it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_voice: Option<OwnerVoiceStatus>,
}

/// Whether this machine knows how the person sounds. The voice print itself is never sent anywhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerVoiceStatus {
    /// `None` until the person records their voice: the check is off.
    pub recorded_at_ms: Option<u64>,
}

/// Metadata returned once an utterance has been synthesized and buffered for chunked reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtteranceReady {
    pub utterance_id: String,
    pub spoken_text: String,
    pub sample_rate_hz: u32,
    pub total_bytes: u64,
    pub truncated: bool,
}

/// Bounded PCM chunk returned by `VoiceService::read_audio_chunk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioChunk {
    pub utterance_id: String,
    pub offset: u64,
    pub pcm_base64: String,
    pub eof: bool,
}

/// Owner-scoped Vault handle for a cloud voice provider (`voice-<sha256(owner)>-<provider>`).
pub fn vault_key(owner: &str, provider: VoiceProvider) -> Option<String> {
    let name = match provider {
        VoiceProvider::Local => return None,
        VoiceProvider::Openai => "openai",
        VoiceProvider::Elevenlabs => "elevenlabs",
    };
    let owner_hash = Sha256::digest(owner.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Some(format!("voice-{owner_hash}-{name}"))
}
