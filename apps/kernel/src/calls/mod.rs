//! Kernel phone call service: ModemManager backend, person-owned call policy, and audio bridge.

pub mod agent_loop;
pub mod bridge;
pub mod duplex_call;
pub mod modem;
pub mod policy;

#[cfg(test)]
mod agent_loop_tests;
#[cfg(test)]
mod duplex_call_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

pub use agent_loop::{
    resample_pcm16_linear, BufferCallAudioSink, CallAgentConfig, CallAgentResponder,
    CallAgentSession, CallAgentTurn, CallAudioSink, CallFuture, CallLoopEvent, CallTranscriber,
    InterruptibleReplyOutcome, LocalWhisperCallTranscriber, OutboundFrameResult,
    PreparedOutboundReply, DEFAULT_OUTBOUND_FRAME_BYTES, MAX_CALLER_UTTERANCE_BYTES,
};
pub use bridge::{
    BridgeHandle, CallAudioBridge, LoopbackCallBridge, PipeWireCallBridge,
    DEFAULT_CALL_SAMPLE_RATE_HZ, DEFAULT_MODEM_CAPTURE_NODE, DEFAULT_MODEM_PLAYBACK_NODE,
};
pub use duplex_call::{
    build_call_voice_instructions, DuplexCallAudit, DuplexCallConfig, DuplexCallEvent,
    DuplexCallHandle, DuplexCallState, DuplexCallTranscriptLine, DuplexCallTranscriptSpeaker,
    CALL_DISCLOSURE_INCOMING, CALL_DISCLOSURE_OUTGOING, DEFAULT_DUPLEX_LATENCY_TARGET_MS,
};
pub use modem::{
    parse_call_detail_json, parse_call_list_json, parse_modem_detail_json, parse_modem_list_json,
    validate_call_id, validate_dtmf_tones, validate_modem_id, CallDirection, CallRecord, CallState,
    MmcliModemBackend, MockModemBackend, ModemBackend, ModemFuture, ModemInfo,
};
pub use policy::{
    load_policy, normalize_phone_number, policy_path, save_policy, CallAgentSpec, CallPolicy,
    CallVoiceEngineMode, InboundCallMode, InboundDecision, OutboundDecision, QuietHours,
    ResolvedCallVoiceEngine, DEFAULT_MAX_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS,
    MIN_CALL_DURATION_SECS, POLICY_FILE_NAME,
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
}

/// Coordinates person-owned [`CallPolicy`], [`ModemBackend`], and [`CallAudioBridge`].
pub struct CallService {
    dir: PathBuf,
    backend: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
    state: Mutex<CallServiceState>,
}

impl CallService {
    pub fn new_with_mmcli(dir: PathBuf) -> Arc<Self> {
        Self::with_parts(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(PipeWireCallBridge::new()),
        )
    }

    pub fn with_parts(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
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
            state: Mutex::new(CallServiceState {
                policy,
                active_calls: BTreeMap::new(),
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

    /// Hangs up a call and tears down its audio bridge without leaking state.
    pub async fn hangup_call(&self, modem_id: &str, call_id: &str) -> Result<(), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;
        let key = (modem_id.to_string(), call_id.to_string());
        match self.backend.hangup_call(modem_id, call_id).await {
            Ok(()) => {
                let bridge_result = self.stop_bridge_blocking(call_id).await;
                self.lock().active_calls.remove(&key);
                bridge_result?;
                Ok(())
            }
            Err(error) if is_call_already_gone_error(&error) => {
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

    /// Starts the full-duplex live voice engine for an already-active call under the
    /// designated call agent, enforcing call policy and matching-agent-provider rules.
    pub async fn start_duplex_call(
        self: &Arc<Self>,
        duplex_sessions: Arc<crate::voice_capabilities::DuplexSessionManager>,
        config: DuplexCallConfig,
        invoker: Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
        sink: Arc<dyn CallAudioSink>,
    ) -> Result<DuplexCallHandle, DaemonError> {
        validate_modem_id(&config.modem_id)?;
        validate_call_id(&config.call_id)?;
        let active_key = (config.modem_id.clone(), config.call_id.clone());
        let policy = {
            let guard = self.lock();
            if !guard.active_calls.contains_key(&active_key) {
                return Err(refuse(
                    "calls_not_active",
                    format!(
                        "Call `{}` on modem `{}` is not active; answer or place the call first.",
                        config.call_id, config.modem_id
                    ),
                    false,
                ));
            }
            guard.policy.clone()
        };

        let mut config = config;
        if let Some(agent) = policy.call_agent.as_ref() {
            let requested = config.voice_provider.trim().to_ascii_lowercase();
            let mut effective_policy = policy.clone();
            if let Some(effective_agent) = effective_policy.call_agent.as_mut() {
                if effective_agent.duplex_provider.is_none() && !requested.is_empty() {
                    effective_agent.duplex_provider = Some(requested.clone());
                }
            }
            let availability = duplex_sessions
                .configured_duplex_providers(&config.owner_id, config.vault.clone())
                .await?;
            if availability.vault_locked {
                return match agent.voice_engine {
                    CallVoiceEngineMode::Auto => Err(refuse(
                        "calls_duplex_not_selected",
                        "Unlock your kernel's Vault to enable full-duplex voice; falling back to cascade.",
                        false,
                    )),
                    CallVoiceEngineMode::Duplex => Err(crate::voice_capabilities::duplex::duplex_error(
                        "voice_vault_locked",
                        "Unlock your kernel's Vault, then try duplex voice again.",
                        false,
                    )),
                    CallVoiceEngineMode::Cascade => Err(refuse(
                        "calls_duplex_not_selected",
                        "Call policy selected cascade voice instead of full-duplex voice.",
                        false,
                    )),
                };
            }
            let resolved =
                effective_policy.resolve_call_voice_engine(&availability.provider_ids)?;
            match resolved {
                ResolvedCallVoiceEngine::Duplex { provider_id, voice } => {
                    config.voice_provider = provider_id;
                    if config.voice.is_none() {
                        config.voice = voice;
                    }
                    config.agent_provider = agent.provider.clone();
                }
                ResolvedCallVoiceEngine::Cascade { fallback_reason } => {
                    return Err(refuse(
                        "calls_duplex_not_selected",
                        fallback_reason.unwrap_or_else(|| {
                            "Call policy selected cascade voice instead of full-duplex voice."
                                .to_owned()
                        }),
                        false,
                    ));
                }
            }
        }
        config.max_call_duration_secs = policy.max_call_duration_secs;

        DuplexCallHandle::start(Arc::clone(self), duplex_sessions, config, invoker, sink).await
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
