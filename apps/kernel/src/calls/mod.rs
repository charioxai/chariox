//! Kernel phone call service: ModemManager backend, person-owned call policy, and audio bridge.

pub mod agent_loop;
pub mod alsa_bridge;
pub mod bridge;
pub mod callaudiod;
pub mod dsp_bridge;
pub mod mixer;
pub mod modem;
pub mod piper_worker;
pub mod policy;
pub mod voice_driver;

#[cfg(test)]
mod agent_loop_tests;
#[cfg(test)]
mod dsp_bridge_tests;
#[cfg(test)]
mod row1037_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot, Notify};

pub use agent_loop::{
    resample_pcm16_linear, run_call_voice_duplex, split_spoken_sentences, BufferCallAudioSink,
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioSink,
    CallFuture, CallLoopEvent, CallTranscriber, CallTranscriptEvent, CallTranscriptObserver,
    CallTranscriptSpeaker, DuplexCallRunSummary, InterruptibleReplyOutcome,
    LocalWhisperCallTranscriber, OutboundFrameResult, PreparedOutboundReply, VecTranscriptObserver,
    DEFAULT_OFFLINE_FALLBACK_REPLY, DEFAULT_OUTBOUND_FRAME_BYTES, MAX_CALLER_UTTERANCE_BYTES,
};
pub use alsa_bridge::{
    AlsaCallAudioSink, AlsaCallBridge, AlsaCallCapture, AlsaCallConfig, CallAudioCapture,
    SliceCallAudioCapture, DEFAULT_ALSA_PLAYBACK_BUFFER_US,
};
pub use bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, LoopbackCallBridge,
    DEFAULT_CALL_SAMPLE_RATE_HZ,
};
pub use dsp_bridge::DspCallBridge;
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
    DefaultCallAgentResponder, DEFAULT_CALL_GREETING,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallVoiceFailure {
    pub modem_id: String,
    pub call_id: String,
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallVoiceLifecycleEvent {
    Completed {
        modem_id: String,
        call_id: String,
        summary: DuplexCallRunSummary,
    },
    Failed(CallVoiceFailure),
}

struct SupervisedVoiceTask {
    generation: u64,
    task: voice_driver::ActiveCallVoiceTask,
}

struct CallServiceState {
    policy: CallPolicy,
    active_calls: BTreeMap<(String, String), ActiveCall>,
    next_voice_generation: u64,
    voice_tasks: BTreeMap<(String, String), SupervisedVoiceTask>,
    voice_failures: BTreeMap<(String, String), CallVoiceFailure>,
}

/// Coordinates person-owned [`CallPolicy`], [`ModemBackend`], [`CallAudioBridge`], and an optional
/// [`CallVoiceFactory`] that drives full-duplex Chariox voice while a call is active.
pub struct CallService {
    dir: PathBuf,
    backend: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
    voice_factory: Option<Arc<dyn CallVoiceFactory>>,
    state: Arc<Mutex<CallServiceState>>,
    voice_events: broadcast::Sender<CallVoiceLifecycleEvent>,
}

impl Drop for CallService {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            for (_, entry) in std::mem::take(&mut state.voice_tasks) {
                entry.task.abort_immediately();
            }
        }
    }
}

impl CallService {
    pub fn new_with_mmcli(dir: PathBuf) -> Arc<Self> {
        Self::with_parts(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(DspCallBridge::new()),
        )
    }

    /// Creates a call service wired to ModemManager, [`DspCallBridge`] (the single owner of DSP
    /// routes, mic cut, and `callaudiod` mode), and a [`CallVoiceFactory`] that opens capture,
    /// playback, Piper speech, and Whisper transcription whenever a call is answered or placed.
    pub fn new_with_mmcli_and_voice(
        dir: PathBuf,
        voice_factory: Arc<dyn CallVoiceFactory>,
    ) -> Arc<Self> {
        Self::with_parts_and_voice(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(DspCallBridge::new()),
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
        let (voice_events, _) = broadcast::channel(32);
        Arc::new(Self {
            dir,
            backend,
            bridge,
            voice_factory,
            state: Arc::new(Mutex::new(CallServiceState {
                policy,
                active_calls: BTreeMap::new(),
                next_voice_generation: 0,
                voice_tasks: BTreeMap::new(),
                voice_failures: BTreeMap::new(),
            })),
            voice_events,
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

    pub fn has_voice_factory(&self) -> bool {
        self.voice_factory.is_some()
    }

    pub fn has_active_voice_driver(&self, modem_id: &str, call_id: &str) -> bool {
        self.lock()
            .voice_tasks
            .contains_key(&(modem_id.to_string(), call_id.to_string()))
    }

    pub fn voice_failure(&self, modem_id: &str, call_id: &str) -> Option<CallVoiceFailure> {
        self.lock()
            .voice_failures
            .get(&(modem_id.to_string(), call_id.to_string()))
            .cloned()
    }

    pub fn subscribe_voice_events(&self) -> broadcast::Receiver<CallVoiceLifecycleEvent> {
        self.voice_events.subscribe()
    }

    async fn register_active_call_and_voice(
        &self,
        modem_id: &str,
        call: &CallRecord,
        bridge: &BridgeHandle,
        started_at_ms: u64,
    ) -> Result<(), DaemonError> {
        let parts = if let Some(factory) = self.voice_factory.as_ref().map(Arc::clone) {
            let max_duration = self.policy().max_call_duration_secs;
            let modem_owned = modem_id.to_string();
            let call_owned = call.clone();
            let bridge_owned = bridge.clone();
            let built = tokio::task::spawn_blocking(move || {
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
            Some(built)
        } else {
            None
        };

        let key = (modem_id.to_string(), call.id.clone());
        let active_record = ActiveCall {
            modem_id: modem_id.to_string(),
            call: call.clone(),
            bridge: Some(bridge.clone()),
            started_at_ms,
        };

        let Some(parts) = parts else {
            let mut state = self.lock();
            state.voice_failures.remove(&key);
            state.active_calls.insert(key, active_record);
            return Ok(());
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let (arm_tx, arm_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<Result<DuplexCallRunSummary, DaemonError>>();

        let (generation, previous) = {
            let mut state = self.lock();
            state.next_voice_generation = state.next_voice_generation.wrapping_add(1);
            let generation = state.next_voice_generation;
            let task_cancel = Arc::clone(&cancel);
            let task_notify = Arc::clone(&cancel_notify);
            let state_arc = Arc::clone(&self.state);
            let bridge_arc = Arc::clone(&self.bridge);
            let backend_arc = Arc::clone(&self.backend);
            let events_tx = self.voice_events.clone();
            let key_owned = key.clone();
            let modem_owned = modem_id.to_string();
            let call_id_owned = call.id.clone();

            let join_handle = tokio::spawn(async move {
                if arm_rx.await.is_err() {
                    return;
                }
                let result = voice_driver::run_call_voice_duplex_owned(
                    parts.session,
                    parts.capture,
                    task_cancel,
                    task_notify,
                    parts.initial_greeting,
                )
                .await;

                let (was_active, had_bridge) = {
                    let mut guard = state_arc
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let matches_current = guard
                        .voice_tasks
                        .get(&key_owned)
                        .is_some_and(|entry| entry.generation == generation);
                    if matches_current {
                        guard.voice_tasks.remove(&key_owned);
                        let removed_call = guard.active_calls.remove(&key_owned);
                        (true, removed_call.is_some_and(|c| c.bridge.is_some()))
                    } else {
                        (false, false)
                    }
                };

                if was_active {
                    if had_bridge {
                        let bridge_call_id = call_id_owned.clone();
                        let bridge_for_stop = Arc::clone(&bridge_arc);
                        let _ = tokio::task::spawn_blocking(move || {
                            bridge_for_stop.stop_bridge(&bridge_call_id)
                        })
                        .await;
                    }
                    match &result {
                        Ok(summary) => {
                            let _ = events_tx.send(CallVoiceLifecycleEvent::Completed {
                                modem_id: modem_owned.clone(),
                                call_id: call_id_owned.clone(),
                                summary: summary.clone(),
                            });
                            if summary.ended_by_max_duration {
                                let _ = backend_arc.hangup_call(&modem_owned, &call_id_owned).await;
                            }
                        }
                        Err(error) => {
                            let failure = failure_from_error(&modem_owned, &call_id_owned, error);
                            crate::logging::warn_with_fields(
                                "calls.voice",
                                "call voice driver exited with error; released bridge and settled call",
                                serde_json::json!({
                                    "modem_id": failure.modem_id,
                                    "call_id": failure.call_id,
                                    "code": failure.code,
                                    "error": failure.message,
                                }),
                            );
                            {
                                let mut guard = state_arc
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                guard.voice_failures.insert(key_owned, failure.clone());
                            }
                            let _ = events_tx.send(CallVoiceLifecycleEvent::Failed(failure));
                            let _ = backend_arc.hangup_call(&modem_owned, &call_id_owned).await;
                        }
                    }
                } else if let Err(ref error) = result {
                    let failure = failure_from_error(&modem_owned, &call_id_owned, error);
                    {
                        let mut guard = state_arc
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.voice_failures.insert(key_owned, failure.clone());
                    }
                    let _ = events_tx.send(CallVoiceLifecycleEvent::Failed(failure));
                }

                let _ = done_tx.send(result);
            });

            let supervised = SupervisedVoiceTask {
                generation,
                task: voice_driver::ActiveCallVoiceTask::from_supervised(
                    cancel,
                    cancel_notify,
                    join_handle.abort_handle(),
                    done_rx,
                ),
            };
            state.voice_failures.remove(&key);
            state.active_calls.insert(key.clone(), active_record);
            let previous = state.voice_tasks.insert(key, supervised);
            (generation, previous)
        };
        let _ = generation;
        let _ = arm_tx.send(());
        if let Some(prev) = previous {
            let _ = prev.task.stop().await;
        }
        Ok(())
    }

    async fn stop_voice_driver(&self, modem_id: &str, call_id: &str) {
        let key = (modem_id.to_string(), call_id.to_string());
        let entry = self.lock().voice_tasks.remove(&key);
        if let Some(entry) = entry {
            if let Some(Err(error)) = entry.task.stop().await {
                let failure = failure_from_error(modem_id, call_id, &error);
                crate::logging::warn_with_fields(
                    "calls.voice",
                    "call voice driver returned error on stop",
                    serde_json::json!({
                        "modem_id": failure.modem_id,
                        "call_id": failure.call_id,
                        "code": failure.code,
                        "error": failure.message,
                    }),
                );
                self.lock().voice_failures.insert(key, failure.clone());
                let _ = self
                    .voice_events
                    .send(CallVoiceLifecycleEvent::Failed(failure));
            }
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
            .register_active_call_and_voice(modem_id, &accepted, &bridge, started_at_ms)
            .await
        {
            let _ = self.stop_bridge_blocking(call_id).await;
            let _ = self.backend.hangup_call(modem_id, call_id).await;
            return Err(error);
        }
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
                    .register_active_call_and_voice(modem_id, &call, &bridge, started_at_ms)
                    .await
                {
                    let _ = self.stop_bridge_blocking(&call.id).await;
                    let _ = self.backend.hangup_call(modem_id, &call.id).await;
                    return Err(error);
                }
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

fn failure_from_error(modem_id: &str, call_id: &str, error: &DaemonError) -> CallVoiceFailure {
    let (code, message, retryable) = match error {
        DaemonError::RelayTransport {
            code,
            message,
            retryable,
            ..
        } => (code.clone(), message.clone(), *retryable),
        other => (
            "calls_voice_driver_failed".to_string(),
            other.to_string(),
            true,
        ),
    };
    CallVoiceFailure {
        modem_id: modem_id.to_string(),
        call_id: call_id.to_string(),
        code,
        message,
        retryable,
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
