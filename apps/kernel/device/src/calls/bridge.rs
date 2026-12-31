// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Call audio bridge: the call audio path the calls service starts and stops with each call, and a test loopback.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::modem::validate_call_id;
use crate::error::DaemonError;

pub const DEFAULT_CALL_SAMPLE_RATE_HZ: u32 = 16_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeHandle {
    pub call_id: String,
    pub playback_target: String,
    pub capture_source: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub call_audio_mode: CallAudioModeState,
    pub audio_use: CallAudioUse,
}

/// Whether the phone shell's call audio daemon (callaudiod) put the sound card in call mode for the call: the
/// earpiece and microphone routes a person needs who takes the call over. The bridge's own audio does not depend on
/// it, so a refusal does not stop the call; it stays visible on the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CallAudioModeState {
    Call,
    AudioModeRefused {
        reason: String,
    },
    /// The bridge has no phone shell audio (the test loopback).
    NotUsed,
}

/// Who talks on the person's side of the call: the person keeps the phone's microphone; the kernel's call voice
/// has it cut so the caller hears only what is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallAudioUse {
    Person,
    KernelVoice,
}

pub trait CallAudioBridge: Send + Sync {
    fn start_bridge(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError>;
    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError>;
    /// The person's microphone mute and loudspeaker on a bridged call.
    fn set_audio_route(&self, call_id: &str, muted: bool, speaker: bool)
        -> Result<(), DaemonError>;
    /// The route the bridge holds for a call, read after a refused change.
    fn audio_route(&self, call_id: &str) -> Option<crate::local::CallAudioRoute> {
        let _ = call_id;
        None
    }
    /// The person takes the call from the kernel's voice: the phone's microphone goes back to the call.
    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError>;
    /// Called once a bridged call reaches `Active` (e.g. an outgoing call is answered) so the
    /// bridge can reopen a stale voice path (after a pre-pickup speaker change), re-arm in-call
    /// DSP switches on the live voice session, and verify readback.
    fn on_call_active(&self, call_id: &str) -> Result<(), DaemonError> {
        let _ = call_id;
        Ok(())
    }
    /// Reopens the voice path and re-arms in-call DSP switches when audible outbound reply audio
    /// does not appear on `VOICE_RECORD_TX` (`hw:0,4`). Returns `Ok(true)` when the path was
    /// reopened, or `Ok(false)` when the call is no longer active unmuted kernel voice.
    fn recover_silent_uplink(&self, call_id: &str) -> Result<bool, DaemonError> {
        let _ = call_id;
        Ok(false)
    }
    /// Returns `(arecord_binary, uplink_capture_pcm)` when the bridge exposes a `VOICE_RECORD_TX`
    /// uplink tap (`MultiMedia5`) for live level proof.
    fn uplink_proof_device(&self, call_id: &str) -> Option<(String, String)> {
        let _ = call_id;
        None
    }
    /// Monotonic count of successful voice-path reopens on this bridge (speaker switches in
    /// `set_audio_route`, pick-up reopen in `on_call_active`, or closed-loop recovery in
    /// `recover_silent_uplink`). Read lock-free by uplink monitoring so a muted speaker
    /// round-trip (on then off) or pre-first-write reopen still restarts a stopped reader once.
    fn voice_reopen_count(&self, call_id: &str) -> u64 {
        let _ = call_id;
        0
    }
    /// Moves an active call to kernel/remote audio: cuts the phone's handset microphone while keeping DSP routes open.
    fn hand_to_kernel_voice(&self, call_id: &str) -> Result<(), DaemonError> {
        let _ = call_id;
        Ok(())
    }
    /// Moves the call between the person and the agent with the mute of the part that starts: the person's muted
    /// microphone and a muted agent are two things, neither carries over to the other (row 1845). When the agent cannot
    /// have the call's sound, the person keeps it as it was.
    fn hand_over(&self, call_id: &str, to: CallAudioUse, muted: bool) -> Result<(), DaemonError> {
        let route = self.audio_route(call_id);
        let settle = |wanted: bool| match route {
            Some(route) if route.muted != wanted => {
                self.set_audio_route(call_id, wanted, route.speaker)
            }
            _ => Ok(()),
        };
        // Silence first, sound last: nobody is heard for a moment in between.
        let moved = (|| {
            if muted {
                settle(true)?;
            }
            match to {
                CallAudioUse::Person => self.hand_to_person(call_id)?,
                CallAudioUse::KernelVoice => self.hand_to_kernel_voice(call_id)?,
            }
            if muted {
                Ok(())
            } else {
                settle(false)
            }
        })();
        if moved.is_err() && to == CallAudioUse::KernelVoice {
            let back = self.hand_to_person(call_id).and_then(|()| {
                match (route, self.audio_route(call_id)) {
                    (Some(was), Some(now)) if was.muted != now.muted => {
                        self.set_audio_route(call_id, was.muted, now.speaker)
                    }
                    _ => Ok(()),
                }
            });
            if let Err(error) = back {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the person's microphone did not come back after a refused hand-over",
                    serde_json::json!({ "modem_call_id": call_id, "error": error.to_string() }),
                );
            }
        }
        moved
    }
    /// The phone's own output during the agent's part: the person hears the agent there beside the caller, at the
    /// ear or on the loudspeaker. `None` when this device cannot do it. It ends with [`Self::hand_to_person`] and
    /// [`Self::stop_bridge`].
    fn open_person_output(
        &self,
        handle: &BridgeHandle,
    ) -> Option<std::sync::Arc<dyn super::CallAudioSink>> {
        let _ = handle;
        None
    }
    /// Whether [`Self::play_end_tones`] can be heard at call volume on this device.
    fn plays_end_tones(&self) -> bool {
        false
    }
    /// Two short soft tones on the active call output (earpiece or speaker), at call volume,
    /// after the other side ended the call and before [`Self::stop_bridge`] (row 1803).
    fn play_end_tones(&self, call_id: &str) {
        let _ = call_id;
    }
    /// Opens the kernel's own streams of a bridged call: what the caller says, and a sink into what the caller
    /// hears. The kernel's call voice (an agent on the call) and remote call audio use them. By default they are
    /// the ALSA PCMs the handle names, played and recorded with `aplay`/`arecord`.
    fn open_streams(&self, handle: &BridgeHandle) -> Result<CallStreams, DaemonError> {
        let alsa = super::AlsaCallBridge::new();
        let capture = alsa.open_capture(handle)?;
        let sink = alsa.open_sink(handle)?;
        Ok((Box::new(capture), std::sync::Arc::new(sink)))
    }
}

/// The capture and playback streams of one bridged call.
pub type CallStreams = (
    Box<dyn super::CallAudioCapture>,
    std::sync::Arc<dyn super::CallAudioSink>,
);

#[derive(Debug, Default)]
struct LoopbackState {
    active: BTreeMap<String, BridgeHandle>,
    started_calls: Vec<String>,
    stopped_calls: Vec<String>,
    #[cfg(any(test, feature = "test-support"))]
    handoffs: Vec<CallAudioUse>,
    /// The calls that got the end tones, once a test offers them.
    end_tones: Option<Vec<String>>,
    rx_pcm: BTreeMap<String, Vec<u8>>,
    tx_pcm: BTreeMap<String, Vec<u8>>,
    routes: BTreeMap<String, (bool, bool)>,
}

/// Deterministic in-memory audio bridge for automated call tests and drills.
#[derive(Debug, Default)]
pub struct LoopbackCallBridge {
    state: Mutex<LoopbackState>,
    /// How long giving a call's audio back takes (a slow mixer), for tests of what happens meanwhile.
    stop_delay: Mutex<std::time::Duration>,
    /// How long starting a call's audio takes (callaudiod's mode switch), for tests of what happens meanwhile.
    start_delay: Mutex<std::time::Duration>,
    /// The code the next starts of a call's audio are refused with, for tests of what the person sees then.
    start_refusal: Mutex<Option<&'static str>>,
    /// One-shot barrier pausing the next `hand_to_person` / `hand_to_kernel_voice` for concurrency tests.
    #[cfg(test)]
    hand_over_gate: Mutex<
        Option<(
            std::sync::mpsc::SyncSender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
}

impl LoopbackCallBridge {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, LoopbackState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_bridged(&self, call_id: &str) -> bool {
        self.lock().active.contains_key(call_id)
    }

    pub fn active_call_ids(&self) -> Vec<String> {
        self.lock().active.keys().cloned().collect()
    }

    pub fn started_history(&self) -> Vec<String> {
        self.lock().started_calls.clone()
    }

    /// From now on this test bridge plays end tones.
    #[cfg(test)]
    pub(super) fn offer_end_tones(&self) {
        self.lock().end_tones = Some(Vec::new());
    }

    #[cfg(test)]
    pub(super) fn end_tones(&self) -> Vec<String> {
        self.lock().end_tones.clone().unwrap_or_default()
    }

    /// The last `(muted, speaker)` set on a bridged call.
    pub fn audio_route(&self, call_id: &str) -> Option<(bool, bool)> {
        self.lock().routes.get(call_id).copied()
    }

    pub fn audio_use(&self, call_id: &str) -> Option<CallAudioUse> {
        self.lock()
            .active
            .get(call_id)
            .map(|handle| handle.audio_use)
    }

    /// Every later stop of a call's audio takes `delay`.
    pub fn delay_stops(&self, delay: std::time::Duration) {
        *self
            .stop_delay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = delay;
    }

    pub fn delay_starts(&self, delay: std::time::Duration) {
        *self
            .start_delay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = delay;
    }

    #[cfg(test)]
    pub fn pause_next_hand_over(
        &self,
    ) -> (
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::SyncSender<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        *self
            .hand_over_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    #[cfg(test)]
    fn wait_hand_over_gate(&self) {
        let gate = self
            .hand_over_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some((entered_tx, release_rx)) = gate {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        }
    }

    pub fn refuse_starts(&self, code: Option<&'static str>) {
        *self
            .start_refusal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = code;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn handoffs(&self) -> Vec<CallAudioUse> {
        self.lock().handoffs.clone()
    }

    pub fn stopped_history(&self) -> Vec<String> {
        self.lock().stopped_calls.clone()
    }

    pub fn push_rx_audio(&self, call_id: &str, pcm: &[u8]) -> Result<(), DaemonError> {
        let mut state = self.lock();
        if !state.active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_inactive",
                format!("Cannot write RX audio: call `{call_id}` is not bridged."),
                false,
            ));
        }
        state
            .rx_pcm
            .entry(call_id.to_string())
            .or_default()
            .extend_from_slice(pcm);
        Ok(())
    }

    pub fn take_rx_audio(&self, call_id: &str) -> Vec<u8> {
        self.lock().rx_pcm.remove(call_id).unwrap_or_default()
    }

    pub fn push_tx_audio(&self, call_id: &str, pcm: &[u8]) -> Result<(), DaemonError> {
        let mut state = self.lock();
        if !state.active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_inactive",
                format!("Cannot write TX audio: call `{call_id}` is not bridged."),
                false,
            ));
        }
        state
            .tx_pcm
            .entry(call_id.to_string())
            .or_default()
            .extend_from_slice(pcm);
        Ok(())
    }

    pub fn take_tx_audio(&self, call_id: &str) -> Vec<u8> {
        self.lock().tx_pcm.remove(call_id).unwrap_or_default()
    }
}

impl CallAudioBridge for LoopbackCallBridge {
    fn start_bridge(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
        let delay = *self
            .start_delay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::thread::sleep(delay);
        let refusal = *self
            .start_refusal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(code) = refusal {
            return Err(super::refuse(code, "The call audio did not start.", true));
        }
        let mut state = self.lock();
        if state.active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_already_active",
                format!("Audio bridge is already active for call `{call_id}`."),
                false,
            ));
        }
        let handle = BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: format!("loopback://out/{call_id}"),
            capture_source: format!("loopback://in/{call_id}"),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            channels: 1,
            call_audio_mode: CallAudioModeState::NotUsed,
            audio_use,
        };
        state.active.insert(call_id.to_string(), handle.clone());
        state.started_calls.push(call_id.to_string());
        Ok(handle)
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let delay = *self
            .stop_delay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::thread::sleep(delay);
        let mut state = self.lock();
        if state.active.remove(call_id).is_some() {
            state.stopped_calls.push(call_id.to_string());
        }
        // Discard transient call audio immediately once the call ends.
        state.rx_pcm.remove(call_id);
        state.tx_pcm.remove(call_id);
        state.routes.remove(call_id);
        Ok(())
    }

    fn audio_route(&self, call_id: &str) -> Option<crate::local::CallAudioRoute> {
        let (muted, speaker) = Self::audio_route(self, call_id)?;
        Some(crate::local::CallAudioRoute { muted, speaker })
    }

    fn plays_end_tones(&self) -> bool {
        self.lock().end_tones.is_some()
    }

    fn play_end_tones(&self, call_id: &str) {
        let mut state = self.lock();
        // Only a call that still has its audio can play at call volume.
        if state.active.contains_key(call_id) {
            state
                .end_tones
                .get_or_insert_default()
                .push(call_id.to_string());
        }
    }

    fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
        #[cfg(test)]
        self.wait_hand_over_gate();
        let mut state = self.lock();
        let handle = state.active.get_mut(call_id).ok_or_else(|| {
            super::refuse(
                "calls_bridge_inactive",
                format!("Call `{call_id}` is not bridged."),
                false,
            )
        })?;
        handle.audio_use = CallAudioUse::Person;
        #[cfg(any(test, feature = "test-support"))]
        state.handoffs.push(CallAudioUse::Person);
        Ok(())
    }

    fn hand_to_kernel_voice(&self, call_id: &str) -> Result<(), DaemonError> {
        #[cfg(test)]
        self.wait_hand_over_gate();
        let mut state = self.lock();
        let handle = state.active.get_mut(call_id).ok_or_else(|| {
            super::refuse(
                "calls_bridge_inactive",
                format!("Call `{call_id}` is not bridged."),
                false,
            )
        })?;
        handle.audio_use = CallAudioUse::KernelVoice;
        #[cfg(any(test, feature = "test-support"))]
        state.handoffs.push(CallAudioUse::KernelVoice);
        Ok(())
    }

    fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<(), DaemonError> {
        let mut state = self.lock();
        if !state.active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_inactive",
                format!("Call `{call_id}` is not bridged."),
                false,
            ));
        }
        state.routes.insert(call_id.to_string(), (muted, speaker));
        Ok(())
    }
}
