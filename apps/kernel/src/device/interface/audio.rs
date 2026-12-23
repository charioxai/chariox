// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Call audio served by a pack program: the kernel's [`CallAudioBridge`] over device service v1, and alert
//! feedback (sound and vibration) through the same `audio` service.

use super::wire::services::audio;
use super::PackClient;
use crate::calls::{BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse};
use crate::error::DaemonError;
use serde_json::{json, Value};
use std::sync::OnceLock;

pub struct SocketCallAudioBridge {
    client: PackClient,
    capabilities: OnceLock<Vec<String>>,
}

impl SocketCallAudioBridge {
    pub fn new(client: PackClient) -> Self {
        Self {
            client,
            capabilities: OnceLock::new(),
        }
    }

    /// The program's capability list, asked once; a program that does not answer `hello` has none.
    pub fn has_capability(&self, capability: &str) -> bool {
        let capabilities = match self.capabilities.get() {
            Some(capabilities) => capabilities,
            None => match self.client.hello() {
                Ok(hello) => self.capabilities.get_or_init(|| hello.capabilities),
                Err(_) => return false,
            },
        };
        capabilities.iter().any(|name| name == capability)
    }

    /// Sound and vibration for one alert, when the pack plays them.
    pub fn feedback(&self, event: &str, urgency: audio::Urgency) -> Result<(), DaemonError> {
        if !self.has_capability(audio::CAP_FEEDBACK) {
            return Err(super::unsupported(
                super::Service::Audio,
                "The device pack plays no alert feedback.",
            ));
        }
        let _: Value = self.client.call(
            audio::FEEDBACK,
            audio::FeedbackParams {
                event: event.into(),
                urgency,
            },
        )?;
        Ok(())
    }

    fn call_only(&self, method: &str, call_id: &str) -> Result<(), DaemonError> {
        crate::calls::validate_call_id(call_id)?;
        let _: Value = self.client.call(
            method,
            audio::CallParams {
                call_id: call_id.into(),
            },
        )?;
        Ok(())
    }
}

fn wire_use(audio_use: CallAudioUse) -> audio::AudioUse {
    match audio_use {
        CallAudioUse::Person => audio::AudioUse::Person,
        CallAudioUse::KernelVoice => audio::AudioUse::KernelVoice,
    }
}

impl CallAudioBridge for SocketCallAudioBridge {
    fn start_bridge(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        crate::calls::validate_call_id(call_id)?;
        let handle: audio::Handle = self.client.call(
            audio::START_CALL_AUDIO,
            audio::StartParams {
                call_id: call_id.into(),
                audio_use: wire_use(audio_use),
            },
        )?;
        if handle.call_id != call_id {
            return Err(crate::calls::refuse(
                "calls_audio_bridge_invalid_config",
                "The device pack started call audio for another call.",
                false,
            ));
        }
        Ok(BridgeHandle {
            call_id: handle.call_id,
            playback_target: handle.playback,
            capture_source: handle.capture,
            sample_rate_hz: handle.sample_rate_hz,
            channels: handle.channels,
            call_audio_mode: match handle.mode {
                audio::Mode::Call => CallAudioModeState::Call,
                audio::Mode::Refused { reason } => CallAudioModeState::AudioModeRefused { reason },
                audio::Mode::NotUsed => CallAudioModeState::NotUsed,
            },
            audio_use,
        })
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        self.call_only(audio::STOP_CALL_AUDIO, call_id)
    }

    fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        crate::calls::validate_call_id(call_id)?;
        let _: Value = self.client.call(
            audio::SET_ROUTE,
            audio::SetRouteParams {
                call_id: call_id.into(),
                muted,
                speaker,
            },
        )?;
        Ok(())
    }

    fn audio_route(&self, call_id: &str) -> Option<crate::local::CallAudioRoute> {
        let route: Option<audio::Route> = self
            .client
            .call(audio::ROUTE, json!({ "call_id": call_id }))
            .ok()?;
        route.map(|route| crate::local::CallAudioRoute {
            muted: route.muted,
            speaker: route.speaker,
        })
    }

    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
        self.call_only(audio::HAND_TO_PERSON, call_id)
    }

    fn hand_to_kernel_voice(&self, call_id: &str) -> Result<(), DaemonError> {
        self.call_only(audio::HAND_TO_KERNEL_VOICE, call_id)
    }

    fn open_streams(
        &self,
        handle: &BridgeHandle,
    ) -> Result<crate::calls::CallStreams, DaemonError> {
        if !self.has_capability(audio::CAP_STREAMS_ALSA) {
            return Err(crate::calls::refuse(
                "calls_voice_unavailable",
                "The device pack gives the kernel no call audio streams, so only a person can talk on its calls.",
                false,
            ));
        }
        let alsa = crate::calls::AlsaCallBridge::new();
        let capture = alsa.open_capture(handle)?;
        let sink = alsa.open_sink(handle)?;
        Ok((Box::new(capture), std::sync::Arc::new(sink)))
    }
}
