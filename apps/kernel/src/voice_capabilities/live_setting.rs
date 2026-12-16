//! The person's live voice choice (Settings > Voice): which live voice model talks for them on calls and in
//! conversations, and whether the kernel uses one at all.
use serde::{Deserialize, Serialize};

use super::{voice_provider_descriptor, VoiceCapability};

/// `auto`: a live voice whenever the chosen provider's key is saved, else the step-by-step voices. `off`: always the
/// step-by-step voices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveVoiceMode {
    #[default]
    Auto,
    Off,
}

/// The person's live voice choice. With no provider chosen, the first live voice provider whose key is saved talks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LiveVoiceSettings {
    pub mode: LiveVoiceMode,
    pub provider: Option<String>,
    /// The provider's voice id; none: the provider's default voice.
    pub voice: Option<String>,
}

/// What talks: a live voice provider, or the step-by-step voices with why not the live one (none when `off`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveVoicePick {
    Live {
        provider_id: String,
        voice: Option<String>,
    },
    StepByStep {
        reason: Option<String>,
    },
}

impl LiveVoiceSettings {
    /// Checks a choice once, at the boundary: the provider must offer a live voice.
    pub fn normalized(self) -> Result<Self, String> {
        let provider = self
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(id) = provider.as_deref() {
            let live = voice_provider_descriptor(id)
                .is_some_and(|descriptor| descriptor.supports(VoiceCapability::Duplex));
            if !live {
                return Err(format!(
                    "`{id}` has no live voice. Choose one of: {}.",
                    super::providers_matching_capabilities(&[VoiceCapability::Duplex])
                        .iter()
                        .map(|descriptor| descriptor.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        let voice = self
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|voice| !voice.is_empty())
            .map(ToOwned::to_owned);
        Ok(Self {
            mode: self.mode,
            provider,
            voice,
        })
    }

    /// Picks the voice for one conversation. `keyed` are the live voice providers whose key is saved.
    pub fn pick(&self, keyed: &[&str]) -> LiveVoicePick {
        if self.mode == LiveVoiceMode::Off {
            return LiveVoicePick::StepByStep { reason: None };
        }
        let chosen = match self.provider.as_deref() {
            Some(id) => voice_provider_descriptor(id),
            None => keyed.first().and_then(|id| voice_provider_descriptor(id)),
        };
        let reason = match chosen {
            Some(descriptor) if keyed.contains(&descriptor.id) => {
                return LiveVoicePick::Live {
                    provider_id: descriptor.id.to_owned(),
                    voice: self.voice.clone(),
                };
            }
            Some(descriptor) => format!(
                "Save your {} API key in Settings → Voice to use its live voice.",
                descriptor.display_name
            ),
            None => "Save a live voice API key in Settings → Voice to use a live voice.".to_owned(),
        };
        LiveVoicePick::StepByStep {
            reason: Some(reason),
        }
    }
}
