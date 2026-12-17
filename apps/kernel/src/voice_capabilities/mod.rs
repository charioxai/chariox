//! Voice capability registry and duplex voice-front orchestration.
//!
//! Duplex (real-time speech) models are a voice capability, never an agent
//! provider: the speech model is the voice front and invokes the Chariox agent
//! through the normal kernel prompt path as a tool (`ask_chariox_agent`).
pub mod bindings;
pub mod duplex;
pub mod gemini_live;
pub mod manager;

#[cfg(test)]
mod manager_tests;
#[cfg(test)]
mod tests;

pub use bindings::AppVoiceBindings;
pub use duplex::{DuplexGuidance, MAX_GUIDANCE_CHARS};
pub use gemini_live::{
    GeminiLiveCodec, GeminiLiveTransport, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ, GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ, GEMINI_LIVE_URL,
};

pub use manager::{
    duplex_vault_key, AgentPromptHandler, AgentToolInvocation, ConfiguredDuplexProviders,
    DuplexSessionManager, DuplexSessionSummary, KernelVaultKeyResolver, SpokenAgentToolBridge,
    StartDuplexSessionRequest, StartedDuplexSession, VaultKeyResolver, DEFAULT_AGENT_TOOL_TIMEOUT,
    DEFAULT_DUPLEX_INSTRUCTIONS, DEFAULT_DUPLEX_VOICE, EMPTY_AGENT_REPLY_FALLBACK,
    MAX_DUPLEX_AUDIO_CHUNK_BYTES, MAX_SESSIONS_PER_OWNER, MAX_TOTAL_SESSIONS,
};

use chariox_app_package::Capabilities;
pub use chariox_app_package::VoiceCapability;
use serde::{Deserialize, Serialize};

/// Describes one speech or duplex provider and the voice capabilities it offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VoiceProviderDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    /// Optional agent harness id when the same vendor also ships an agent CLI.
    pub agent_provider_id: Option<&'static str>,
    pub capabilities: &'static [VoiceCapability],
    pub local: bool,
}

impl VoiceProviderDescriptor {
    pub fn supports(&self, capability: VoiceCapability) -> bool {
        self.capabilities.contains(&capability)
    }

    pub fn supports_all(&self, required: &[VoiceCapability]) -> bool {
        required.iter().all(|capability| self.supports(*capability))
    }
}

/// Authoritative kernel table of voice-capable providers and their tags.
pub const VOICE_PROVIDERS: &[VoiceProviderDescriptor] = &[
    VoiceProviderDescriptor {
        id: "local-whisper",
        display_name: "On this kernel (speech recognition)",
        agent_provider_id: None,
        capabilities: &[VoiceCapability::Listen],
        local: true,
    },
    VoiceProviderDescriptor {
        id: "local-piper",
        display_name: "On this kernel (Piper)",
        agent_provider_id: None,
        capabilities: &[VoiceCapability::Speak],
        local: true,
    },
    VoiceProviderDescriptor {
        id: "openai",
        display_name: "OpenAI",
        agent_provider_id: Some("codex"),
        capabilities: &[
            VoiceCapability::Listen,
            VoiceCapability::Speak,
            VoiceCapability::Duplex,
        ],
        local: false,
    },
    VoiceProviderDescriptor {
        id: "elevenlabs",
        display_name: "ElevenLabs",
        agent_provider_id: None,
        capabilities: &[
            VoiceCapability::Listen,
            VoiceCapability::Speak,
            VoiceCapability::Duplex,
        ],
        local: false,
    },
    VoiceProviderDescriptor {
        id: "gemini",
        display_name: "Gemini",
        agent_provider_id: Some("antigravity"),
        capabilities: &[VoiceCapability::Duplex],
        local: false,
    },
];

/// Result of matching an App's declared voice capability requirements against
/// the kernel's registered voice providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppVoiceSetupPlan {
    pub required: Vec<VoiceCapability>,
    pub matching_provider_ids: Vec<String>,
    pub setup_available: bool,
}

pub fn voice_provider_descriptor(id: &str) -> Option<&'static VoiceProviderDescriptor> {
    VOICE_PROVIDERS.iter().find(|provider| provider.id == id)
}

pub fn voice_capabilities_for_agent_provider(
    agent_provider_id: &str,
) -> &'static [VoiceCapability] {
    VOICE_PROVIDERS
        .iter()
        .find(|provider| provider.agent_provider_id == Some(agent_provider_id))
        .map_or(&[], |provider| provider.capabilities)
}

/// Returns every voice provider that advertises all `required` capabilities.
pub fn providers_matching_capabilities(
    required: &[VoiceCapability],
) -> Vec<&'static VoiceProviderDescriptor> {
    VOICE_PROVIDERS
        .iter()
        .filter(|provider| provider.supports_all(required))
        .collect()
}

/// Builds the filtered provider list offered when setting up an App whose
/// manifest declares `capabilities.voice`.
pub fn app_voice_setup_plan(capabilities: &Capabilities) -> AppVoiceSetupPlan {
    app_voice_setup_plan_with_available(&capabilities.voice, None)
}

/// Builds the App voice setup plan restricted to an optional subset of
/// configured/enabled provider ids on this kernel.
pub fn app_voice_setup_plan_with_available(
    required: &[VoiceCapability],
    configured_provider_ids: Option<&[&str]>,
) -> AppVoiceSetupPlan {
    if required.is_empty() {
        return AppVoiceSetupPlan {
            required: Vec::new(),
            matching_provider_ids: Vec::new(),
            setup_available: true,
        };
    }
    let matching_provider_ids: Vec<String> = providers_matching_capabilities(required)
        .into_iter()
        .filter(|provider| {
            configured_provider_ids.is_none_or(|configured| configured.contains(&provider.id))
        })
        .map(|provider| provider.id.to_owned())
        .collect();
    let setup_available = !matching_provider_ids.is_empty();
    AppVoiceSetupPlan {
        required: required.to_vec(),
        matching_provider_ids,
        setup_available,
    }
}
