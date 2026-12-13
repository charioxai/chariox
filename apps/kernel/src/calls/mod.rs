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

/// Cascade (STT -> agent responder -> TTS) components used when `CallVoiceEngineMode::Auto`
/// falls back from duplex or when `CallVoiceEngineMode::Cascade` is configured.
pub struct CascadeCallParts {
    pub transcriber: Arc<dyn CallTranscriber>,
    pub responder: Arc<dyn CallAgentResponder>,
    pub tts_engine: Arc<dyn crate::voice::engine::TtsEngine>,
    pub voice_dir: PathBuf,
}

/// Live voice engine started for an active agent-handled call.
pub enum StartedCallVoice {
    Duplex(Box<DuplexCallHandle>),
    Cascade {
        session: Box<CallAgentSession>,
        fallback_reason: Option<String>,
    },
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

    async fn resolve_call_voice_for_active_call(
        &self,
        duplex_sessions: &crate::voice_capabilities::DuplexSessionManager,
        config: &mut DuplexCallConfig,
    ) -> Result<ResolvedCallVoiceEngine, DaemonError> {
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
        config.max_call_duration_secs = policy.max_call_duration_secs;

        let Some(agent) = policy.call_agent.as_ref() else {
            return Ok(ResolvedCallVoiceEngine::Duplex {
                provider_id: config.voice_provider.clone(),
                voice: config.voice.clone(),
            });
        };

        let requested = config.voice_provider.trim().to_ascii_lowercase();
        let mut effective_policy = policy.clone();
        if let Some(effective_agent) = effective_policy.call_agent.as_mut() {
            if effective_agent.duplex_provider.is_none() && !requested.is_empty() {
                effective_agent.duplex_provider = Some(requested.clone());
            }
        }

        // Check provider-type compatibility first so a mismatched explicit Duplex policy
        // reports `calls_duplex_agent_mismatch` even if the Vault is currently locked.
        let all_duplex: Vec<&str> = crate::voice_capabilities::providers_matching_capabilities(&[
            crate::voice_capabilities::VoiceCapability::Duplex,
        ])
        .into_iter()
        .map(|provider| provider.id)
        .collect();
        let structural = effective_policy.resolve_call_voice_engine(&all_duplex)?;
        if let ResolvedCallVoiceEngine::Cascade { fallback_reason } = structural {
            return Ok(ResolvedCallVoiceEngine::Cascade { fallback_reason });
        }

        let availability = duplex_sessions
            .configured_duplex_providers(&config.owner_id, config.vault.clone())
            .await?;
        if availability.vault_locked {
            return match agent.voice_engine {
                CallVoiceEngineMode::Auto => Ok(ResolvedCallVoiceEngine::Cascade {
                    fallback_reason: Some(
                        "Unlock your kernel's Vault to enable full-duplex voice; falling back to cascade."
                            .to_owned(),
                    ),
                }),
                CallVoiceEngineMode::Duplex => {
                    Err(crate::voice_capabilities::duplex::duplex_error(
                        "voice_vault_locked",
                        "Unlock your kernel's Vault, then try duplex voice again.",
                        false,
                    ))
                }
                CallVoiceEngineMode::Cascade => Ok(ResolvedCallVoiceEngine::Cascade {
                    fallback_reason: None,
                }),
            };
        }

        let resolved = effective_policy.resolve_call_voice_engine(&availability.provider_ids)?;
        if let ResolvedCallVoiceEngine::Duplex {
            ref provider_id,
            ref voice,
        } = resolved
        {
            config.voice_provider = provider_id.clone();
            if config.voice.is_none() {
                config.voice = voice.clone();
            }
            config.agent_provider = agent.provider.clone();
        }
        Ok(resolved)
    }

    /// Starts the appropriate voice engine for an active agent-handled call:
    /// full-duplex when configured and permitted by policy, or the local cascade
    /// [`CallAgentSession`] when `CallVoiceEngineMode::Auto` falls back or
    /// `CallVoiceEngineMode::Cascade` is configured. Explicit `Duplex` still
    /// returns actionable refusals when the key is missing/locked or mismatched.
    pub async fn start_call_voice(
        self: &Arc<Self>,
        duplex_sessions: Arc<crate::voice_capabilities::DuplexSessionManager>,
        mut config: DuplexCallConfig,
        invoker: Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
        cascade: CascadeCallParts,
        sink: Arc<dyn CallAudioSink>,
    ) -> Result<StartedCallVoice, DaemonError> {
        match self
            .resolve_call_voice_for_active_call(&duplex_sessions, &mut config)
            .await?
        {
            ResolvedCallVoiceEngine::Duplex { .. } => {
                let handle = DuplexCallHandle::start(
                    Arc::clone(self),
                    duplex_sessions,
                    config,
                    invoker,
                    sink,
                )
                .await?;
                Ok(StartedCallVoice::Duplex(Box::new(handle)))
            }
            ResolvedCallVoiceEngine::Cascade { fallback_reason } => {
                let mut agent_cfg = CallAgentConfig::new(
                    config.call_id,
                    config.modem_id,
                    config.caller_number,
                    config.direction,
                    cascade.voice_dir,
                );
                agent_cfg.max_call_duration_secs = config.max_call_duration_secs;
                let session = CallAgentSession::new(
                    agent_cfg,
                    cascade.transcriber,
                    cascade.responder,
                    cascade.tts_engine,
                    sink,
                );
                Ok(StartedCallVoice::Cascade {
                    session: Box::new(session),
                    fallback_reason,
                })
            }
        }
    }

    /// Starts the full-duplex live voice engine for an already-active call under the
    /// designated call agent, refusing if call policy selects cascade instead.
    pub async fn start_duplex_call(
        self: &Arc<Self>,
        duplex_sessions: Arc<crate::voice_capabilities::DuplexSessionManager>,
        mut config: DuplexCallConfig,
        invoker: Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
        sink: Arc<dyn CallAudioSink>,
    ) -> Result<DuplexCallHandle, DaemonError> {
        match self
            .resolve_call_voice_for_active_call(&duplex_sessions, &mut config)
            .await?
        {
            ResolvedCallVoiceEngine::Duplex { .. } => {
                DuplexCallHandle::start(Arc::clone(self), duplex_sessions, config, invoker, sink)
                    .await
            }
            ResolvedCallVoiceEngine::Cascade { fallback_reason } => Err(refuse(
                "calls_duplex_not_selected",
                fallback_reason.unwrap_or_else(|| {
                    "Call policy selected cascade voice instead of full-duplex voice.".to_owned()
                }),
                false,
            )),
        }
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
