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

pub trait CallAudioBridge: Send + Sync {
    fn start_bridge(&self, call_id: &str) -> Result<BridgeHandle, DaemonError>;
    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError>;
}

#[derive(Debug, Default)]
struct LoopbackState {
    active: BTreeMap<String, BridgeHandle>,
    started_calls: Vec<String>,
    stopped_calls: Vec<String>,
    rx_pcm: BTreeMap<String, Vec<u8>>,
    tx_pcm: BTreeMap<String, Vec<u8>>,
}

/// Deterministic in-memory audio bridge for automated call tests and drills.
#[derive(Debug, Default)]
pub struct LoopbackCallBridge {
    state: Mutex<LoopbackState>,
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
    fn start_bridge(&self, call_id: &str) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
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
        };
        state.active.insert(call_id.to_string(), handle.clone());
        state.started_calls.push(call_id.to_string());
        Ok(handle)
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        let mut state = self.lock();
        if state.active.remove(call_id).is_some() {
            state.stopped_calls.push(call_id.to_string());
        }
        // Discard transient call audio immediately once the call ends.
        state.rx_pcm.remove(call_id);
        state.tx_pcm.remove(call_id);
        Ok(())
    }
}
