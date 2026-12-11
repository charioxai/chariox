//! Kernel phone call service: ModemManager backend, person-owned call policy, and audio bridge.

pub mod agent_loop;
pub mod alsa_bridge;
pub mod bridge;
pub mod modem;
pub mod piper_worker;
pub mod policy;
pub mod voice_driver;

#[cfg(test)]
mod agent_loop_tests;
#[cfg(test)]
mod row1037_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

pub use agent_loop::{
    resample_pcm16_linear, run_call_voice_duplex, split_spoken_sentences, BufferCallAudioSink,
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioSink,
    CallFuture, CallLoopEvent, CallTranscriber, CallTranscriptEvent, CallTranscriptObserver,
    CallTranscriptSpeaker, DuplexCallRunSummary, InterruptibleReplyOutcome,
    LocalWhisperCallTranscriber, OutboundFrameResult, PreparedOutboundReply, VecTranscriptObserver,
    DEFAULT_OFFLINE_FALLBACK_REPLY, DEFAULT_OUTBOUND_FRAME_BYTES, MAX_CALLER_UTTERANCE_BYTES,
};
pub use alsa_bridge::{
    AlsaCallAudioSink, AlsaCallBridge, AlsaCallCapture, AlsaCallConfig, AlsaMixerSetting,
    CallAudioCapture, SliceCallAudioCapture, DEFAULT_ALSA_CALL_CARD, DEFAULT_ALSA_CAPTURE_DEVICE,
    DEFAULT_ALSA_PLAYBACK_BUFFER_US, DEFAULT_ALSA_PLAYBACK_DEVICE,
};
pub use bridge::{
    BridgeHandle, CallAudioBridge, LoopbackCallBridge, PipeWireCallBridge,
    DEFAULT_CALL_SAMPLE_RATE_HZ, DEFAULT_MODEM_CAPTURE_NODE, DEFAULT_MODEM_PLAYBACK_NODE,
};
pub use modem::{
    parse_call_detail_json, parse_call_list_json, parse_modem_detail_json, parse_modem_list_json,
    validate_call_id, validate_dtmf_tones, validate_modem_id, CallDirection, CallRecord, CallState,
    MmcliModemBackend, MockModemBackend, ModemBackend, ModemFuture, ModemInfo,
};
pub use piper_worker::PersistentPiperEngine;
pub use policy::{
    load_policy, normalize_caller_id, normalize_country_code, normalize_phone_number, policy_path,
    save_policy, CallPolicy, InboundCallMode, InboundDecision, OutboundDecision, QuietHours,
    DEFAULT_MAX_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS, MIN_CALL_DURATION_SECS,
    POLICY_FILE_NAME,
};
pub use voice_driver::{
    run_call_voice_duplex_owned, AlsaCharioxVoiceFactory, CallVoiceFactory, CallVoiceSessionParts,
};

use crate::error::DaemonError;

pub(crate) fn refuse(code: &str, message: impl Into<String>, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "calls",
        code: code.to_string(),
        message: message.into(),
        retryable,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCall {
    pub modem_id: String,
    pub call: CallRecord,
    pub bridge: Option<BridgeHandle>,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum IncomingCallOutcome {
    Answered {
        call: CallRecord,
        bridge: BridgeHandle,
    },
    AwaitingOwner {
        call: CallRecord,
        reason: String,
    },
    Declined {
        call: CallRecord,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OutboundCallOutcome {
    Placed {
        call: Box<CallRecord>,
        bridge: Box<BridgeHandle>,
    },
    ConfirmationRequired {
        number: String,
    },
    Denied {
        reason: String,
    },
}

struct CallServiceState {
    policy: CallPolicy,
    active_calls: BTreeMap<(String, String), ActiveCall>,
    voice_tasks: BTreeMap<(String, String), voice_driver::ActiveCallVoiceTask>,
}

/// Coordinates person-owned [`CallPolicy`], [`ModemBackend`], [`CallAudioBridge`], and an optional
/// [`CallVoiceFactory`] that drives full-duplex Chariox voice while a call is active.
pub struct CallService {
    dir: PathBuf,
    backend: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
    voice_factory: Option<Arc<dyn CallVoiceFactory>>,
    state: Mutex<CallServiceState>,
}

impl Drop for CallService {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            for (_, task) in std::mem::take(&mut state.voice_tasks) {
                task.abort_immediately();
            }
        }
    }
}

impl CallService {
    pub fn new_with_mmcli(dir: PathBuf) -> Arc<Self> {
        Self::with_parts(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(PipeWireCallBridge::new()),
        )
    }

    /// Creates a call service wired to ModemManager, the real ALSA DSP call-audio bridge
    /// (OnePlus 6 sdm845 q6voice pseudo-ports), and a [`CallVoiceFactory`] that opens capture,
    /// playback, Piper speech, and Whisper transcription whenever a call is answered or placed.
    pub fn new_with_mmcli_alsa(
        dir: PathBuf,
        alsa_config: AlsaCallConfig,
        voice_factory: Arc<dyn CallVoiceFactory>,
    ) -> Arc<Self> {
        Self::with_parts_and_voice(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(AlsaCallBridge::new(alsa_config)),
            voice_factory,
        )
    }

    pub fn with_parts(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Arc<Self> {
        Self::build(dir, backend, bridge, None)
    }

    /// Creates a call service with custom modem, audio bridge, and live voice driver factory.
    pub fn with_parts_and_voice(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
        voice_factory: Arc<dyn CallVoiceFactory>,
    ) -> Arc<Self> {
        Self::build(dir, backend, bridge, Some(voice_factory))
    }

    fn build(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
        voice_factory: Option<Arc<dyn CallVoiceFactory>>,
    ) -> Arc<Self> {
        let policy = match policy::load_policy(&dir) {
            Ok(policy) => policy,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.policy",
                    "falling back to fail-safe call policy after load failure",
                    serde_json::json!({
                        "dir": dir.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
                CallPolicy::default()
            }
        };
        Arc::new(Self {
            dir,
            backend,
            bridge,
            voice_factory,
            state: Mutex::new(CallServiceState {
                policy,
                active_calls: BTreeMap::new(),
                voice_tasks: BTreeMap::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, CallServiceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn policy(&self) -> CallPolicy {
        self.lock().policy.clone()
    }

    pub fn update_policy(&self, policy: CallPolicy) -> Result<CallPolicy, DaemonError> {
        let mut state = self.lock();
        let saved = policy::save_policy(&self.dir, &policy)?;
        state.policy = saved.clone();
        Ok(saved)
    }

    pub async fn list_modems(&self) -> Result<Vec<ModemInfo>, DaemonError> {
        self.backend.list_modems().await
    }

    pub async fn list_calls(&self, modem_id: &str) -> Result<Vec<CallRecord>, DaemonError> {
        validate_modem_id(modem_id)?;
        self.backend.list_calls(modem_id).await
    }

    pub fn active_calls(&self) -> Vec<ActiveCall> {
        self.lock().active_calls.values().cloned().collect()
    }

    pub fn has_active_voice_driver(&self, modem_id: &str, call_id: &str) -> bool {
        self.lock()
            .voice_tasks
            .contains_key(&(modem_id.to_string(), call_id.to_string()))
    }

    async fn start_voice_driver_if_configured(
        &self,
        modem_id: &str,
        call: &CallRecord,
        bridge: &BridgeHandle,
    ) -> Result<(), DaemonError> {
        let Some(factory) = self.voice_factory.as_ref().map(Arc::clone) else {
            return Ok(());
        };
        let max_duration = self.policy().max_call_duration_secs;
        let modem_owned = modem_id.to_string();
        let call_owned = call.clone();
        let bridge_owned = bridge.clone();
        let parts = tokio::task::spawn_blocking(move || {
            factory.build_session(&modem_owned, &call_owned, &bridge_owned, max_duration)
        })
        .await
        .map_err(|error| {
            refuse(
                "calls_voice_start_failed",
                format!("Call voice session setup task failed: {error}."),
                true,
            )
        })??;
        let task = voice_driver::ActiveCallVoiceTask::spawn(parts);
        let key = (modem_id.to_string(), call.id.clone());
        let previous = self.lock().voice_tasks.insert(key, task);
        if let Some(prev) = previous {
            let _ = prev.stop().await;
        }
        Ok(())
    }

    async fn stop_voice_driver(&self, modem_id: &str, call_id: &str) {
        let key = (modem_id.to_string(), call_id.to_string());
        let task = self.lock().voice_tasks.remove(&key);
        if let Some(task) = task {
            let _ = task.stop().await;
        }
    }

    /// Evaluates policy for an incoming call and either auto-answers, waits for the owner, or declines.
    pub async fn handle_incoming_call(
        &self,
        modem_id: &str,
        call_id: &str,
        minute_of_day: u16,
    ) -> Result<IncomingCallOutcome, DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let calls = self.backend.list_calls(modem_id).await?;
        let call = calls
            .into_iter()
            .find(|entry| entry.id == call_id)
            .ok_or_else(|| {
                refuse(
                    "calls_not_found",
                    format!("Call `{call_id}` on modem `{modem_id}` was not found."),
                    false,
                )
            })?;
        if call.direction != CallDirection::Incoming {
            return Err(refuse(
                "calls_invalid_direction",
                format!("Call `{call_id}` is not an incoming call."),
                false,
            ));
        }

        let decision = self.policy().evaluate_inbound(&call.number, minute_of_day);
        match decision {
            InboundDecision::Decline { reason } => {
                self.backend.hangup_call(modem_id, call_id).await?;
                self.lock()
                    .active_calls
                    .remove(&(modem_id.to_string(), call_id.to_string()));
                Ok(IncomingCallOutcome::Declined {
                    call: CallRecord {
                        state: CallState::Terminated,
                        state_reason: Some("declined_by_policy".to_string()),
                        ..call
                    },
                    reason,
                })
            }
            InboundDecision::AskOwner { reason } => {
                Ok(IncomingCallOutcome::AwaitingOwner { call, reason })
            }
            InboundDecision::AutoAnswer => {
                let (answered, bridge) = self.answer_call(modem_id, call_id).await?;
                Ok(IncomingCallOutcome::Answered {
                    call: answered,
                    bridge,
                })
            }
        }
    }

    async fn start_bridge_blocking(&self, call_id: &str) -> Result<BridgeHandle, DaemonError> {
        let bridge = Arc::clone(&self.bridge);
        let call_id = call_id.to_string();
        tokio::task::spawn_blocking(move || bridge.start_bridge(&call_id))
            .await
            .map_err(|error| {
                refuse(
                    "calls_audio_bridge_failed",
                    format!("Audio bridge start task failed: {error}."),
                    true,
                )
            })?
    }

    async fn stop_bridge_blocking(&self, call_id: &str) -> Result<(), DaemonError> {
        let bridge = Arc::clone(&self.bridge);
        let call_id = call_id.to_string();
        tokio::task::spawn_blocking(move || bridge.stop_bridge(&call_id))
            .await
            .map_err(|error| {
                refuse(
                    "calls_audio_bridge_failed",
                    format!("Audio bridge stop task failed: {error}."),
                    true,
                )
            })?
    }

    /// Accepts an incoming call on the modem and starts its audio bridge.
    pub async fn answer_call(
        &self,
        modem_id: &str,
        call_id: &str,
    ) -> Result<(CallRecord, BridgeHandle), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;

        let mut accepted = self.backend.accept_call(modem_id, call_id).await?;
        let bridge = match self.start_bridge_blocking(call_id).await {
            Ok(handle) => handle,
            Err(error) => {
                let _ = self.backend.hangup_call(modem_id, call_id).await;
                return Err(error);
            }
        };
        let started_at_ms = accepted
            .started_at_ms
            .unwrap_or_else(crate::session::unix_epoch_ms);
        accepted.started_at_ms = Some(started_at_ms);

        if let Err(error) = self
            .start_voice_driver_if_configured(modem_id, &accepted, &bridge)
            .await
        {
            let _ = self.stop_bridge_blocking(call_id).await;
            let _ = self.backend.hangup_call(modem_id, call_id).await;
            return Err(error);
        }

        self.lock().active_calls.insert(
            (modem_id.to_string(), call_id.to_string()),
            ActiveCall {
                modem_id: modem_id.to_string(),
                call: accepted.clone(),
                bridge: Some(bridge.clone()),
                started_at_ms,
            },
        );
        Ok((accepted, bridge))
    }

    /// Places an outbound call after enforcing call policy and optional owner confirmation.
    pub async fn place_call(
        &self,
        modem_id: &str,
        number: &str,
        owner_confirmed: bool,
    ) -> Result<OutboundCallOutcome, DaemonError> {
        validate_modem_id(modem_id)?;
        let decision = self.policy().evaluate_outbound(number);
        match decision {
            OutboundDecision::Deny { reason } => Ok(OutboundCallOutcome::Denied { reason }),
            OutboundDecision::RequireOwnerConfirmation { number } if !owner_confirmed => {
                Ok(OutboundCallOutcome::ConfirmationRequired { number })
            }
            OutboundDecision::Allow | OutboundDecision::RequireOwnerConfirmation { .. } => {
                let normalized = normalize_phone_number(number).map_err(|error| {
                    refuse(
                        "calls_invalid_number",
                        format!("Invalid destination number: {error}."),
                        false,
                    )
                })?;
                let mut call = self
                    .backend
                    .create_and_start_call(modem_id, &normalized)
                    .await?;
                let bridge = match self.start_bridge_blocking(&call.id).await {
                    Ok(handle) => handle,
                    Err(error) => {
                        let _ = self.backend.hangup_call(modem_id, &call.id).await;
                        return Err(error);
                    }
                };
                let started_at_ms = call
                    .started_at_ms
                    .unwrap_or_else(crate::session::unix_epoch_ms);
                call.started_at_ms = Some(started_at_ms);

                if let Err(error) = self
                    .start_voice_driver_if_configured(modem_id, &call, &bridge)
                    .await
                {
                    let _ = self.stop_bridge_blocking(&call.id).await;
                    let _ = self.backend.hangup_call(modem_id, &call.id).await;
                    return Err(error);
                }

                self.lock().active_calls.insert(
                    (modem_id.to_string(), call.id.clone()),
                    ActiveCall {
                        modem_id: modem_id.to_string(),
                        call: call.clone(),
                        bridge: Some(bridge.clone()),
                        started_at_ms,
                    },
                );
                Ok(OutboundCallOutcome::Placed {
                    call: Box::new(call),
                    bridge: Box::new(bridge),
                })
            }
        }
    }

    /// Hands an active agent-handled call over to the person: stops the voice driver and restores
    /// the audio bridge (unmuting the handset microphone) without hanging up the cellular call.
    pub async fn take_over_call(&self, modem_id: &str, call_id: &str) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let key = (modem_id.to_string(), call_id.to_string());
        if !self.lock().active_calls.contains_key(&key) {
            return Err(refuse(
                "calls_not_found",
                format!("Active call `{call_id}` on modem `{modem_id}` was not found."),
                false,
            ));
        }
        self.stop_voice_driver(modem_id, call_id).await;
        self.stop_bridge_blocking(call_id).await?;
        if let Some(active) = self.lock().active_calls.get_mut(&key) {
            active.bridge = None;
        }
        Ok(())
    }

    /// Hangs up a call and tears down its voice driver and audio bridge without leaking state.
    pub async fn hangup_call(&self, modem_id: &str, call_id: &str) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let key = (modem_id.to_string(), call_id.to_string());
        match self.backend.hangup_call(modem_id, call_id).await {
            Ok(()) => {
                self.stop_voice_driver(modem_id, call_id).await;
                let bridge_result = self.stop_bridge_blocking(call_id).await;
                self.lock().active_calls.remove(&key);
                bridge_result?;
                Ok(())
            }
            Err(error) if is_call_already_gone_error(&error) => {
                self.stop_voice_driver(modem_id, call_id).await;
                let removed = self.lock().active_calls.remove(&key).is_some();
                if removed {
                    let _ = self.stop_bridge_blocking(call_id).await;
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Sends validated DTMF tones (`[0-9A-D*#]`) on an active call.
    pub async fn send_dtmf(
        &self,
        modem_id: &str,
        call_id: &str,
        tones: &str,
    ) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        validate_dtmf_tones(tones)?;
        self.backend.send_dtmf(modem_id, call_id, tones).await
    }

    /// Hangs up any active calls whose duration reached `policy.max_call_duration_secs`.
    pub async fn enforce_max_duration(&self, now_ms: u64) -> Result<Vec<String>, DaemonError> {
        let expired: Vec<(String, String)> = {
            let state = self.lock();
            let max_duration_ms = u64::from(state.policy.max_call_duration_secs) * 1000;
            state
                .active_calls
                .values()
                .filter(|active| now_ms.saturating_sub(active.started_at_ms) >= max_duration_ms)
                .map(|active| (active.modem_id.clone(), active.call.id.clone()))
                .collect()
        };

        let mut terminated = Vec::with_capacity(expired.len());
        let mut first_error = None;
        for (modem_id, call_id) in expired {
            match self.hangup_call(&modem_id, &call_id).await {
                Ok(()) => terminated.push(call_id),
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(terminated)
    }
}

fn is_call_already_gone_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("already terminated")
        || lower.contains("does not exist")
        || lower.contains("call not found")
        || lower.contains("couldn't find call")
        || lower.contains("no such object")
}

fn is_call_already_gone_error(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayTransport { code, message, .. } => {
            code == "calls_not_found" || is_call_already_gone_message(message)
        }
        DaemonError::LocalTransport { message, .. } => is_call_already_gone_message(message),
        _ => false,
    }
}
