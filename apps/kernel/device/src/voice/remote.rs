// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Optional cloud TTS adapters (OpenAI and ElevenLabs).
//!
//! Provider error bodies and transport errors are never returned because they
//! can echo credentials or redirect targets.
use std::io::Read;
use std::time::Duration;

use super::engine::SynthesizedAudio;
use super::{refuse, VoiceProvider};
use crate::error::DaemonError;

/// Sample rate returned by OpenAI (`response_format: "pcm"`) and ElevenLabs (`pcm_24000`).
pub const CLOUD_TTS_SAMPLE_RATE_HZ: u32 = 24_000;
/// Hard ceiling on PCM bytes accepted from a cloud voice response (60s at 24 kHz mono s16le).
pub const CLOUD_TTS_MAX_AUDIO_BYTES: usize = CLOUD_TTS_SAMPLE_RATE_HZ as usize * 2 * 60;

const DEFAULT_OPENAI_VOICE: &str = "alloy";
const DEFAULT_ELEVENLABS_VOICE_ID: &str = "21m00Tcm4TlvDq8ikWAM";

/// HTTP adapter for optional cloud speech synthesis services.
#[derive(Debug, Clone)]
pub struct CloudVoiceServices {
    openai_url: String,
    elevenlabs_url: String,
    agent: ureq::Agent,
}

fn cloud_tts_agent() -> ureq::Agent {
    crate::outbound_dial::agent_builder()
        .timeout(Duration::from_secs(60))
        // Never forward an API key to a redirect destination.
        .redirects(0)
        .build()
}

impl Default for CloudVoiceServices {
    fn default() -> Self {
        Self {
            openai_url: "https://api.openai.com/v1/audio/speech".to_string(),
            elevenlabs_url:
                "https://api.elevenlabs.io/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM?output_format=pcm_24000"
                    .to_string(),
            agent: cloud_tts_agent(),
        }
    }
}

impl CloudVoiceServices {
    /// Creates an adapter pointing both cloud providers to a loopback URL for testing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(url: String) -> Self {
        Self {
            openai_url: url.clone(),
            elevenlabs_url: url,
            agent: cloud_tts_agent(),
        }
    }

    /// Creates an adapter with separate loopback URLs for OpenAI and ElevenLabs testing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_urls(openai_url: String, elevenlabs_url: String) -> Self {
        Self {
            openai_url,
            elevenlabs_url,
            agent: cloud_tts_agent(),
        }
    }

    pub fn synthesize(
        &self,
        provider: VoiceProvider,
        key: &str,
        text: &str,
        voice: Option<&str>,
        first_sound: impl FnOnce(),
    ) -> Result<SynthesizedAudio, DaemonError> {
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(refuse(
                "voice_bad_key",
                "The voice service API key contains invalid characters. Replace it in Settings -> Voice.",
                false,
            ));
        }

        let (url, payload) = match provider {
            VoiceProvider::Openai => {
                let voice_name = voice
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(DEFAULT_OPENAI_VOICE);
                let body = serde_json::json!({
                    "model": "gpt-4o-mini-tts",
                    "input": text,
                    "voice": voice_name,
                    "response_format": "pcm",
                });
                (self.openai_url.clone(), body)
            }
            VoiceProvider::Elevenlabs => {
                let url = match voice.map(str::trim).filter(|value| {
                    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric())
                }) {
                    Some(custom_id)
                        if self.elevenlabs_url.contains(DEFAULT_ELEVENLABS_VOICE_ID) =>
                    {
                        self.elevenlabs_url
                            .replace(DEFAULT_ELEVENLABS_VOICE_ID, custom_id)
                    }
                    _ => self.elevenlabs_url.clone(),
                };
                let body = serde_json::json!({
                    "text": text,
                    "model_id": "eleven_flash_v2_5",
                });
                (url, body)
            }
            VoiceProvider::Local => unreachable!("local voice synthesis uses the local engine"),
        };

        let body_bytes = serde_json::to_vec(&payload).map_err(|_| failed())?;
        let request = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json");
        let request = match provider {
            VoiceProvider::Openai => request.set("Authorization", &format!("Bearer {key}")),
            VoiceProvider::Elevenlabs => request.set("xi-api-key", key),
            VoiceProvider::Local => unreachable!(),
        };

        let response = match request.send_bytes(&body_bytes) {
            Ok(response) if response.status() == 200 => response,
            Ok(_) => return Err(failed()),
            Err(ureq::Error::Status(status, response)) => {
                let mut err_bytes = Vec::new();
                let _ = response
                    .into_reader()
                    .take(65_536)
                    .read_to_end(&mut err_bytes);
                let json: serde_json::Value =
                    serde_json::from_slice(&err_bytes).unwrap_or_default();
                let code = json
                    .pointer("/detail/status")
                    .or_else(|| json.pointer("/error/code"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                return Err(
                    if status == 429
                        || status == 402
                        || matches!(
                            code,
                            "quota_exceeded" | "insufficient_quota" | "payment_required"
                        )
                    {
                        refuse(
                            "voice_quota",
                            "The voice service quota or rate limit was reached. Check your account quota or rate limits, then try again.",
                            true,
                        )
                    } else if status == 401 || status == 403 {
                        refuse(
                            "voice_bad_key",
                            "The voice service rejected the API key. Replace it in Settings -> Voice.",
                            false,
                        )
                    } else if status >= 500 {
                        network()
                    } else {
                        failed()
                    },
                );
            }
            Err(ureq::Error::Transport(_)) => return Err(network()),
        };

        let mut sound = response
            .into_reader()
            .take(CLOUD_TTS_MAX_AUDIO_BYTES as u64 + 1);
        let mut pcm = vec![0; 4_096];
        let first = sound.read(&mut pcm).map_err(|_| network())?;
        pcm.truncate(first);
        if first > 0 {
            first_sound();
            sound.read_to_end(&mut pcm).map_err(|_| network())?;
        }
        if pcm.len() > CLOUD_TTS_MAX_AUDIO_BYTES {
            return Err(refuse(
                "voice_output_too_long",
                "The voice service returned audio exceeding the maximum length.",
                false,
            ));
        }
        if !pcm.len().is_multiple_of(2) {
            pcm.pop();
        }
        if pcm.is_empty() {
            return Err(failed());
        }
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz: CLOUD_TTS_SAMPLE_RATE_HZ,
        })
    }
}

fn network() -> DaemonError {
    refuse(
        "voice_network",
        "The kernel could not reach the voice service. Check its network connection and try again.",
        true,
    )
}

fn failed() -> DaemonError {
    refuse(
        "voice_synthesis_failed",
        "The voice service could not synthesize that reply. Try again.",
        true,
    )
}
