// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel dictation: speech-to-text on the kernel the user is connected to.
use super::*;

/// Recorded speech is 16 kHz mono signed 16-bit little-endian PCM, so the kernel
/// needs no audio decoders and every browser can produce it.
pub const DICTATION_SAMPLE_RATE_HZ: u32 = 16_000;
pub const DICTATION_MAX_AUDIO_BYTES: usize = 120 * DICTATION_SAMPLE_RATE_HZ as usize * 2;
pub const DICTATION_MAX_CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DictationCommand {
    /// Whether the speech model is available; never starts a download.
    Status,
    /// Starts or resumes the pinned model download after the person agreed.
    DownloadModel,
    /// Fetches the better model a phone offers (`DictationStatus::better`) after the person agreed; it is used once it is
    /// complete, and the small one works until then (row 1974, local 1082). Refused with `dictation_mobile_data` while
    /// this machine is not on Wi-Fi, unless `mobile_data` says that the person agrees to that as well.
    DownloadBetterModel {
        #[serde(default)]
        mobile_data: bool,
    },
    /// Changes between the better model and the small one; both stay where they are.
    UseBetterModel { on: bool },
    /// Selects the speech service for this kernel; secrets use the existing Vault flow.
    SetService {
        service: DictationProvider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<DictationServiceOrigin>,
    },
    /// Stops offering dictation until the person selects a service again.
    ClearService,
    /// The person's recognition languages (row 1246).
    SetLanguages {
        /// ISO 639-1 codes such as `es`, main first: one is always used, several are detected among themselves.
        languages: Vec<String>,
        /// Recognize any language instead; `languages` may then be empty.
        auto_detect: bool,
    },
    /// Appends PCM bytes at `offset`; the offset must equal the bytes held so far.
    AppendAudio {
        upload_id: String,
        offset: u64,
        pcm_base64: String,
    },
    /// Discards an abandoned or cancelled upload immediately so its slot is freed at once.
    DiscardAudio { upload_id: String },
    /// Transcribes a bounded partial window without consuming the upload.
    TranscribePartial {
        upload_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<DictationContext>,
    },
    /// Transcribes and discards the upload.
    Transcribe {
        upload_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<DictationContext>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictationContext {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictationRequest {
    pub command: DictationCommand,
}

impl DictationRequest {
    /// Non-secret dictation settings commands an agent may execute through the owner's tool seam.
    /// Audio capture, transcription, and Vault secret operations stay with the person.
    pub fn open_to_agents(&self) -> bool {
        matches!(
            self.command,
            DictationCommand::Status
                | DictationCommand::DownloadModel
                | DictationCommand::DownloadBetterModel { .. }
                | DictationCommand::UseBetterModel { .. }
                | DictationCommand::SetService { .. }
                | DictationCommand::ClearService
                | DictationCommand::SetLanguages { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DictationModelState {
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationProvider {
    #[default]
    Local,
    Openai,
    Elevenlabs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationServiceOriginKind {
    Settings,
    Agent,
    Cli,
    Transfer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictationServiceOrigin {
    pub by: DictationServiceOriginKind,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationKeyState {
    NotRequired,
    Locked,
    Missing,
    Saved,
}

/// A speech model that hears better than the small one, with everything it needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictationBetterModel {
    pub model_id: String,
    /// The whole download: the model and the speech library it needs.
    pub size_bytes: u64,
    /// Free space it needs before it is fetched.
    pub free_bytes_needed: u64,
    /// Memory it holds while it is loaded.
    pub memory_bytes: u64,
    pub model: DictationModelState,
    /// Speech is recognized with this one now.
    pub in_use: bool,
    /// The small model is there, so the person can go back to it.
    pub small_model_ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictationStatus {
    pub configured: bool,
    /// Vault metadata only; the key value never leaves the kernel.
    pub key_state: DictationKeyState,
    pub service: DictationProvider,
    /// The authenticated user's Vault handle for this service, never a value.
    pub vault_key: Option<String>,
    pub model_id: String,
    pub model_size_bytes: u64,
    pub model: DictationModelState,
    /// The better model a phone can use in place of the small one; absent where this machine has only one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub better: Option<DictationBetterModel>,
    /// The person's recognition languages; the phone's language until they choose.
    pub languages: Vec<String>,
    /// Any language is recognized; `languages` stays what the person listed.
    pub auto_detect: bool,
    /// The person chose; otherwise `languages` is the phone's language.
    pub languages_chosen: bool,
    /// Who explicitly chose the dictation service and when; absent if never explicitly chosen
    /// or carried from an older kernel without origin tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_origin: Option<DictationServiceOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum DictationResult {
    Status {
        status: DictationStatus,
    },
    AudioAccepted {
        upload_id: String,
        received_bytes: u64,
    },
    AudioDiscarded {
        upload_id: String,
    },
    PartialTranscript {
        text: String,
        stable_prefix: String,
        language: String,
        processed_bytes: u64,
    },
    Transcript {
        text: String,
        language: String,
    },
}
