//! Kernel phone call service: ModemManager backend, person-owned call policy, and audio bridge.

mod agent_book;
pub mod agent_call;
pub mod agent_loop;
pub mod alsa_bridge;
mod book;
pub mod bridge;
pub mod callaudiod;
pub mod dsp_bridge;
pub mod emergency;
pub mod mixer;
pub mod modem;
pub mod piper_worker;
pub mod policy;
pub mod remote_audio;
pub mod watcher;

#[cfg(test)]
mod agent_call_tests;
#[cfg(test)]
mod agent_loop_tests;
#[cfg(test)]
mod book_tests;
#[cfg(test)]
mod dsp_bridge_tests;
#[cfg(test)]
mod remote_audio_tests;
#[cfg(test)]
mod row1037_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod voice_fixture;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

pub use agent_book::{AgentBinding, AgentHangUp};
pub use agent_loop::{
    resample_pcm16_linear, run_call_voice_duplex, split_spoken_sentences, BufferCallAudioSink,
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioSink,
    CallFuture, CallLoopEvent, CallTranscriber, CallTranscriptEvent, CallTranscriptObserver,
    CallTranscriptSpeaker, DuplexCallRunSummary, DuplexConversation, InterruptibleReplyOutcome,
    LocalWhisperCallTranscriber, OutboundFrameResult, PreparedOutboundReply, ResponderOnly,
    VecTranscriptObserver, DEFAULT_OFFLINE_FALLBACK_REPLY, DEFAULT_OUTBOUND_FRAME_BYTES,
    MAX_CALLER_UTTERANCE_BYTES,
};
pub use alsa_bridge::{
    AlsaCallAudioSink, AlsaCallBridge, AlsaCallCapture, AlsaCallConfig, CallAudioCapture,
    SliceCallAudioCapture, DEFAULT_ALSA_PLAYBACK_BUFFER_US,
};
pub use book::PlaceOutcome;
pub use bridge::{
    BridgeHandle, CallAudioBridge, CallAudioModeState, CallAudioUse, LoopbackCallBridge,
    DEFAULT_CALL_SAMPLE_RATE_HZ,
};
pub use dsp_bridge::DspCallBridge;
pub use modem::{
    parse_call_detail_json, parse_call_list_json, parse_modem_detail_json, parse_modem_list_json,
    validate_call_id, validate_dtmf_tones, validate_modem_id, MmcliModemBackend, MockModemBackend,
    ModemBackend, ModemCall, ModemCallDirection, ModemCallState, ModemFuture, ModemInfo,
};
pub use piper_worker::PersistentPiperEngine;
pub use policy::{
    load_policy, normalize_caller_id, normalize_country_code, normalize_phone_number, policy_path,
    save_policy, CallDefaultAgent, CallPolicy, InboundCallMode, InboundDecision, OutboundDecision,
    QuietHours, DEFAULT_MAX_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS, MIN_CALL_DURATION_SECS,
    POLICY_FILE_NAME,
};
pub use remote_audio::{
    decode_remote_uplink_pcm, AlsaRemoteAudioFactory, AttachedRemoteAudio,
    LoopbackRemoteAudioFactory, RemoteAudioEvent, RemoteAudioFactory, RemoteAudioSession,
    MAX_REMOTE_AUDIO_FRAME_BYTES, REMOTE_DOWNLINK_FRAME_BYTES,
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
    pub call: ModemCall,
    pub bridge: Option<BridgeHandle>,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum IncomingCallOutcome {
    Answered {
        call: ModemCall,
        bridge: BridgeHandle,
    },
    AwaitingOwner {
        call: ModemCall,
        reason: String,
    },
    Declined {
        call: ModemCall,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OutboundCallOutcome {
    Placed {
        call: Box<ModemCall>,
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
    /// Calls with kernel call audio, by modem and modem call id.
    active_calls: BTreeMap<(String, String), ActiveCall>,
    /// The voice-capable modem the kernel watches.
    modem: Option<ModemInfo>,
    /// Open calls by kernel call id.
    calls: BTreeMap<String, book::TrackedCall>,
}

/// Coordinates person-owned [`CallPolicy`], [`ModemBackend`], and [`CallAudioBridge`].
pub struct CallService {
    dir: PathBuf,
    backend: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
    state: Mutex<CallServiceState>,
    /// Moves whenever a call changes; the `calls` kernel resource follows it.
    changes: Arc<crate::runtime::state::RuntimeChangeSignal>,
    /// The voice an agent talks through on a call.
    voice_kit: Arc<dyn agent_call::CallVoiceKit>,
    /// This service, for work that outlives a request (an agent's voice that stops by itself).
    me: std::sync::Weak<CallService>,
    /// Calls the kernel ended by itself (an agent's voice stopped), for the next publish to store and show.
    unpublished: Mutex<Vec<crate::local::CallSnapshot>>,
    /// The agent calls, by kernel call id; an ended one stays until its agent has left its summary.
    agent_calls: Mutex<BTreeMap<String, agent_book::AgentCall>>,
    /// Factory opening capture/playback streams for remote call audio (row 1052).
    remote_audio_factory: Arc<dyn remote_audio::RemoteAudioFactory>,
    /// Exclusive active remote call audio sessions, keyed by kernel call id (row 1052).
    remote_audio: Mutex<BTreeMap<String, Arc<remote_audio::RemoteAudioSession>>>,
    /// Records whether a ringing/hand-over card answer came from a remote client (`!from_the_phone`).
    pending_remote_card: Mutex<BTreeMap<String, bool>>,
    /// The modem is ModemManager's: the kernel follows its signals (not for simulated modems).
    follows_modem_manager: bool,
    /// One reconcile at a time: two could both take the same new call for theirs.
    reconciling: tokio::sync::Mutex<()>,
    #[cfg(test)]
    test_parts: Option<(Arc<MockModemBackend>, Arc<LoopbackCallBridge>)>,
    #[cfg(test)]
    test_voice: Option<Arc<voice_fixture::ScriptedVoiceKit>>,
}

impl CallService {
    pub fn new_with_mmcli(dir: PathBuf) -> Arc<Self> {
        let state_root = dir
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        let mut service = Self::build(
            dir,
            Arc::new(MmcliModemBackend::new()),
            Arc::new(DspCallBridge::new()),
        );
        service.voice_kit = Arc::new(agent_call::PhoneVoiceKit::new(&state_root));
        service.follows_modem_manager = true;
        service.into_arc()
    }

    pub fn follows_modem_manager(&self) -> bool {
        self.follows_modem_manager
    }

    /// The calls service of a test kernel: a simulated voice modem `0` and the loopback audio bridge.
    #[cfg(test)]
    pub fn with_test_modem(dir: PathBuf) -> Arc<Self> {
        let backend = Arc::new(MockModemBackend::new());
        let bridge = Arc::new(LoopbackCallBridge::new());
        let voice = Arc::new(voice_fixture::ScriptedVoiceKit::default());
        let mut service = Self::build(dir, backend.clone(), bridge.clone());
        service.remote_audio_factory = Arc::new(remote_audio::LoopbackRemoteAudioFactory::new(
            bridge.clone(),
        ));
        service.test_parts = Some((backend, bridge));
        service.voice_kit = voice.clone();
        service.test_voice = Some(voice);
        service.into_arc()
    }

    /// A test kernel's calls on a bridge the test controls (`loopback` is the bridge it wraps).
    #[cfg(test)]
    pub fn with_test_bridge(
        dir: PathBuf,
        loopback: Arc<LoopbackCallBridge>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Arc<Self> {
        let backend = Arc::new(MockModemBackend::new());
        let voice = Arc::new(voice_fixture::ScriptedVoiceKit::default());
        let mut service = Self::build(dir, backend.clone(), bridge);
        service.remote_audio_factory = Arc::new(remote_audio::LoopbackRemoteAudioFactory::new(
            loopback.clone(),
        ));
        service.test_parts = Some((backend, loopback));
        service.voice_kit = voice.clone();
        service.test_voice = Some(voice);
        service.into_arc()
    }

    /// The scripted caller and recorded agent voice of a test kernel's calls.
    #[cfg(test)]
    pub fn test_voice(&self) -> Arc<voice_fixture::ScriptedVoiceKit> {
        self.test_voice
            .clone()
            .expect("a test kernel's calls service")
    }

    #[cfg(test)]
    pub fn test_parts(&self) -> (Arc<MockModemBackend>, Arc<LoopbackCallBridge>) {
        self.test_parts
            .clone()
            .expect("a test kernel's calls service")
    }

    pub fn with_parts(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Arc<Self> {
        Self::build(dir, backend, bridge).into_arc()
    }

    fn into_arc(self) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            ..self
        })
    }

    /// Calls the kernel ended by itself since the last publish.
    pub fn take_unpublished(&self) -> Vec<crate::local::CallSnapshot> {
        std::mem::take(
            &mut *self
                .unpublished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn build(
        dir: PathBuf,
        backend: Arc<dyn ModemBackend>,
        bridge: Arc<dyn CallAudioBridge>,
    ) -> Self {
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
        Self {
            dir,
            backend,
            bridge,
            state: Mutex::new(CallServiceState {
                policy,
                active_calls: BTreeMap::new(),
                modem: None,
                calls: BTreeMap::new(),
            }),
            changes: Default::default(),
            voice_kit: Arc::new(agent_call::NoCallVoice),
            agent_calls: Mutex::new(BTreeMap::new()),
            remote_audio_factory: Arc::new(remote_audio::AlsaRemoteAudioFactory),
            remote_audio: Mutex::new(BTreeMap::new()),
            pending_remote_card: Mutex::new(BTreeMap::new()),
            me: std::sync::Weak::new(),
            unpublished: Mutex::new(Vec::new()),
            follows_modem_manager: false,
            reconciling: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            test_parts: None,
            #[cfg(test)]
            test_voice: None,
        }
    }

    pub(crate) fn changes(&self) -> &crate::runtime::state::RuntimeChangeSignal {
        &self.changes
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

    pub async fn list_calls(&self, modem_id: &str) -> Result<Vec<ModemCall>, DaemonError> {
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
        self.admit_by_policy(call, minute_of_day).await
    }

    /// The person's call policy on an incoming call the kernel has just read: declined (hung up), left ringing for
    /// the person, or auto-answered.
    pub(crate) async fn admit_by_policy(
        &self,
        call: ModemCall,
        minute_of_day: u16,
    ) -> Result<IncomingCallOutcome, DaemonError> {
        let (modem_id, call_id) = (call.modem_id.clone(), call.id.clone());
        let (modem_id, call_id) = (modem_id.as_str(), call_id.as_str());
        if call.direction != ModemCallDirection::Incoming {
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
                    call: ModemCall {
                        state: ModemCallState::Terminated,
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
                let (answered, bridge) = self
                    .answer_call(modem_id, call_id, CallAudioUse::KernelVoice)
                    .await?;
                Ok(IncomingCallOutcome::Answered {
                    call: answered,
                    bridge: bridge.expect("the kernel's call voice answers only with call audio"),
                })
            }
        }
    }

    async fn start_bridge_blocking(
        &self,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<BridgeHandle, DaemonError> {
        let bridge = Arc::clone(&self.bridge);
        let call_id = call_id.to_string();
        tokio::task::spawn_blocking(move || bridge.start_bridge(&call_id, audio_use))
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

    /// Accepts an incoming call on the modem and starts its audio bridge. The kernel's call voice needs the call
    /// audio and hangs up without it; a person's call goes on without it (the phone carries the call itself).
    pub async fn answer_call(
        &self,
        modem_id: &str,
        call_id: &str,
        audio_use: CallAudioUse,
    ) -> Result<(ModemCall, Option<BridgeHandle>), DaemonError> {
        validate_modem_id(modem_id)?;
        validate_call_id(call_id)?;

        let mut accepted = self.backend.accept_call(modem_id, call_id).await?;
        let bridge = match (
            self.start_bridge_blocking(call_id, audio_use).await,
            audio_use,
        ) {
            (Ok(handle), _) => Some(handle),
            (Err(error), CallAudioUse::Person) => {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the person's call goes on without the kernel's call audio",
                    serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                );
                None
            }
            (Err(error), CallAudioUse::KernelVoice) => {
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
                bridge: bridge.clone(),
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
                let bridge = match self
                    .start_bridge_blocking(&call.id, CallAudioUse::KernelVoice)
                    .await
                {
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
