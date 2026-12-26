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
/// First streamed PCM chunk threshold (40 ms at 24 kHz mono s16le) so playback starts promptly.
pub const CLOUD_TTS_FIRST_CHUNK_BYTES: usize = CLOUD_TTS_SAMPLE_RATE_HZ as usize * 2 / 25;
/// Subsequent streamed PCM chunk target (100 ms at 24 kHz mono s16le).
pub const CLOUD_TTS_STREAM_CHUNK_BYTES: usize = CLOUD_TTS_SAMPLE_RATE_HZ as usize * 2 / 10;

const DEFAULT_OPENAI_URL: &str = "https://api.openai.com/v1/audio/speech";
const DEFAULT_ELEVENLABS_URL: &str =
    "https://api.elevenlabs.io/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM?output_format=pcm_24000";
const DEFAULT_OPENAI_VOICE: &str = "alloy";
const DEFAULT_ELEVENLABS_VOICE_ID: &str = "21m00Tcm4TlvDq8ikWAM";

/// Environment variable that points OpenAI cloud TTS at a loopback stand-in for drills.
pub const OPENAI_TTS_ENDPOINT_OVERRIDE_ENV: &str = "CHARIOX_VOICE_TTS_ENDPOINT_OPENAI";
/// Environment variable that points ElevenLabs cloud TTS at a loopback stand-in for drills.
pub const ELEVENLABS_TTS_ENDPOINT_OVERRIDE_ENV: &str = "CHARIOX_VOICE_TTS_ENDPOINT_ELEVENLABS";

/// Accepts only `http://` loopback URLs so API keys can never be diverted off-host.
pub(crate) fn loopback_tts_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("http://")?;
    if rest.is_empty() || rest.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    let authority = rest.split('/').next()?;
    if authority.contains('@') {
        return None;
    }
    let is_loopback = authority.starts_with("127.0.0.1:")
        || authority == "127.0.0.1"
        || authority.starts_with("[::1]:")
        || authority == "[::1]"
        || authority.starts_with("localhost:")
        || authority == "localhost";
    is_loopback.then(|| trimmed.to_owned())
}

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
        let openai_url = std::env::var(OPENAI_TTS_ENDPOINT_OVERRIDE_ENV)
            .ok()
            .and_then(|v| loopback_tts_endpoint(&v))
            .unwrap_or_else(|| DEFAULT_OPENAI_URL.to_string());
        let elevenlabs_url = std::env::var(ELEVENLABS_TTS_ENDPOINT_OVERRIDE_ENV)
            .ok()
            .and_then(|v| loopback_tts_endpoint(&v))
            .unwrap_or_else(|| DEFAULT_ELEVENLABS_URL.to_string());
        Self {
            openai_url,
            elevenlabs_url,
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

    fn send_tts_request(
        &self,
        provider: VoiceProvider,
        key: &str,
        text: &str,
        voice: Option<&str>,
    ) -> Result<ureq::Response, DaemonError> {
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

        match request.send_bytes(&body_bytes) {
            Ok(response) if response.status() == 200 => Ok(response),
            Ok(_) => Err(failed()),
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
                Err(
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
                )
            }
            Err(ureq::Error::Transport(_)) => Err(network()),
        }
    }

    /// Streams raw 24 kHz mono s16le PCM chunks directly as they arrive from the HTTP response,
    /// maintaining 2-byte sample alignment across reads. Returning `false` from `on_chunk` cancels
    /// reading immediately.
    pub fn synthesize_streaming(
        &self,
        provider: VoiceProvider,
        key: &str,
        text: &str,
        voice: Option<&str>,
        first_sound: impl FnOnce(),
        mut on_chunk: impl FnMut(Vec<u8>) -> bool,
    ) -> Result<u32, DaemonError> {
        let response = self.send_tts_request(provider, key, text, voice)?;
        let mut sound = response
            .into_reader()
            .take(CLOUD_TTS_MAX_AUDIO_BYTES as u64 + 1);
        let mut read_buf = [0u8; CLOUD_TTS_STREAM_CHUNK_BYTES];
        let mut pending = Vec::with_capacity(CLOUD_TTS_STREAM_CHUNK_BYTES + 1);
        let mut total_bytes: usize = 0;
        let mut first_sound = Some(first_sound);
        let mut emitted_any = false;

        loop {
            let read_len = sound.read(&mut read_buf).map_err(|_| network())?;
            if read_len == 0 {
                break;
            }
            total_bytes += read_len;
            if total_bytes > CLOUD_TTS_MAX_AUDIO_BYTES {
                return Err(refuse(
                    "voice_output_too_long",
                    "The voice service returned audio exceeding the maximum length.",
                    false,
                ));
            }
            if let Some(notify) = first_sound.take() {
                notify();
            }
            pending.extend_from_slice(&read_buf[..read_len]);
            let target = if emitted_any {
                CLOUD_TTS_STREAM_CHUNK_BYTES
            } else {
                CLOUD_TTS_FIRST_CHUNK_BYTES
            };
            if pending.len() >= target {
                let emit_len = pending.len() & !1;
                if emit_len > 0 {
                    let tail = pending.split_off(emit_len);
                    let chunk = std::mem::replace(&mut pending, tail);
                    emitted_any = true;
                    if !on_chunk(chunk) {
                        return Err(refuse(
                            "voice_cancelled",
                            "Speech synthesis was cancelled.",
                            false,
                        ));
                    }
                }
            }
        }

        if !pending.len().is_multiple_of(2) {
            pending.pop();
        }
        if !pending.is_empty() {
            emitted_any = true;
            if !on_chunk(pending) {
                return Err(refuse(
                    "voice_cancelled",
                    "Speech synthesis was cancelled.",
                    false,
                ));
            }
        }
        if !emitted_any {
            return Err(failed());
        }
        Ok(CLOUD_TTS_SAMPLE_RATE_HZ)
    }

    pub fn synthesize(
        &self,
        provider: VoiceProvider,
        key: &str,
        text: &str,
        voice: Option<&str>,
        first_sound: impl FnOnce(),
    ) -> Result<SynthesizedAudio, DaemonError> {
        let mut pcm = Vec::new();
        let sample_rate_hz =
            self.synthesize_streaming(provider, key, text, voice, first_sound, |chunk| {
                pcm.extend_from_slice(&chunk);
                true
            })?;
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz,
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
