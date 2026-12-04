//! Call audio bridge abstraction for PipeWire voice-call nodes and test loopback.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::modem::validate_call_id;
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedCommandExt as _;

pub const DEFAULT_MODEM_PLAYBACK_NODE: &str = "alsa_output.platform-sound.voice-call";
pub const DEFAULT_MODEM_CAPTURE_NODE: &str = "alsa_input.platform-sound.voice-call";
pub const DEFAULT_CALL_SAMPLE_RATE_HZ: u32 = 16_000;
const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeHandle {
    pub call_id: String,
    pub playback_target: String,
    pub capture_source: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

pub trait CallAudioBridge: Send + Sync {
    fn start_bridge(&self, call_id: &str) -> Result<BridgeHandle, DaemonError>;
    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError>;
}

/// PipeWire bridge targeting the cellular modem voice-call sink and source nodes.
#[derive(Debug)]
pub struct PipeWireCallBridge {
    playback_node: String,
    capture_node: String,
    pw_play_binary: String,
    pw_record_binary: String,
    sample_rate_hz: u32,
    active: Mutex<BTreeMap<String, BridgeHandle>>,
}

impl Default for PipeWireCallBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeWireCallBridge {
    pub fn new() -> Self {
        Self::with_nodes(DEFAULT_MODEM_PLAYBACK_NODE, DEFAULT_MODEM_CAPTURE_NODE)
    }

    pub fn with_nodes(playback_node: impl Into<String>, capture_node: impl Into<String>) -> Self {
        Self {
            playback_node: playback_node.into(),
            capture_node: capture_node.into(),
            pw_play_binary: "pw-play".to_string(),
            pw_record_binary: "pw-record".to_string(),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
            active: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_binaries(
        mut self,
        pw_play_binary: impl Into<String>,
        pw_record_binary: impl Into<String>,
    ) -> Self {
        self.pw_play_binary = pw_play_binary.into();
        self.pw_record_binary = pw_record_binary.into();
        self
    }

    pub fn playback_node(&self) -> &str {
        &self.playback_node
    }

    pub fn capture_node(&self) -> &str {
        &self.capture_node
    }

    pub fn is_bridged(&self, call_id: &str) -> bool {
        self.lock().contains_key(call_id)
    }

    pub fn check_pipewire_tools(&self) -> Result<(), DaemonError> {
        check_binary_available(&self.pw_play_binary)?;
        check_binary_available(&self.pw_record_binary)?;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, BridgeHandle>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl CallAudioBridge for PipeWireCallBridge {
    fn start_bridge(&self, call_id: &str) -> Result<BridgeHandle, DaemonError> {
        validate_call_id(call_id)?;
        validate_pipewire_node_name(&self.playback_node, "playback")?;
        validate_pipewire_node_name(&self.capture_node, "capture")?;
        self.check_pipewire_tools()?;

        let mut active = self.lock();
        if active.contains_key(call_id) {
            return Err(super::refuse(
                "calls_bridge_already_active",
                format!("Audio bridge is already active for call `{call_id}`."),
                false,
            ));
        }

        let handle = BridgeHandle {
            call_id: call_id.to_string(),
            playback_target: self.playback_node.clone(),
            capture_source: self.capture_node.clone(),
            sample_rate_hz: self.sample_rate_hz,
            channels: 1,
        };
        active.insert(call_id.to_string(), handle.clone());
        Ok(handle)
    }

    fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
        validate_call_id(call_id)?;
        self.lock().remove(call_id);
        Ok(())
    }
}

fn check_binary_available(binary: &str) -> Result<(), DaemonError> {
    let mut command = crate::process_spawn::command(binary);
    command.arg("--version");
    let output = command.output_with_deadline(TOOL_CHECK_TIMEOUT).map_err(|error| {
        super::refuse(
            "calls_audio_bridge_unavailable",
            format!(
                "PipeWire tool `{binary}` is unavailable: {error}. Install PipeWire audio client tools and try again."
            ),
            true,
        )
    })?;
    if !output.status.success() {
        return Err(super::refuse(
            "calls_audio_bridge_unavailable",
            format!(
                "PipeWire tool `{binary}` failed health check with status {}.",
                output.status
            ),
            true,
        ));
    }
    Ok(())
}

fn validate_pipewire_node_name(name: &str, role: &str) -> Result<(), DaemonError> {
    if name.is_empty() || name.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(super::refuse(
            "calls_audio_bridge_invalid_node",
            format!("Invalid PipeWire {role} node name `{name}`."),
            false,
        ));
    }
    Ok(())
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
