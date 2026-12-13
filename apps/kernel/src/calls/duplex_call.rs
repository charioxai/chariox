//! Full-duplex voice engine under the designated Call Agent (row 1053).
//!
//! A live voice model (OpenAI Realtime or Gemini Live, over official WebSocket
//! protocols with zero provider SDKs) talks directly to the caller while the
//! designated Call Agent supervises:
//! - receives live caller and voice-model transcript lines,
//! - injects mid-call guidance (`inject_guidance`) that updates live behavior,
//! - answers delegated `ask_chariox_agent` questions via the normal kernel path,
//! - hands the call back to the person (`hand_over`) while keeping the modem call up,
//! - or hangs up (`hang_up`) tearing down both the voice session and the modem call.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot};

use super::agent_loop::{resample_pcm16_linear, CallAudioSink};
use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::modem::ModemCallDirection;
use super::policy::{
    DEFAULT_MAX_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS, MIN_CALL_DURATION_SECS,
};
use super::CallService;
use crate::config::UserCredentialVaultConfig;
use crate::error::DaemonError;
use crate::voice_capabilities::duplex::{AgentToolInvoker, DuplexAction, DuplexGuidance};
use crate::voice_capabilities::{
    DuplexSessionManager, StartDuplexSessionRequest, MAX_DUPLEX_AUDIO_CHUNK_BYTES,
};

/// Mandatory disclosure spoken before normal conversation on an incoming call.
pub const CALL_DISCLOSURE_INCOMING: &str =
    "Hello, this is the automated assistant of the person you called.";
/// Mandatory disclosure spoken before normal conversation on an outgoing call.
pub const CALL_DISCLOSURE_OUTGOING: &str =
    "Hello, this is an automated assistant, calling for the person I work for.";
/// Default first-audio latency target for a full-duplex call answer (milliseconds).
pub const DEFAULT_DUPLEX_LATENCY_TARGET_MS: u64 = 1_000;

const CALL_EVENT_BUFFER: usize = 128;

/// Configuration for starting one full-duplex call under the designated call agent.
#[derive(Clone)]
pub struct DuplexCallConfig {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: ModemCallDirection,
    pub owner_id: String,
    pub room_session_id: String,
    pub agent_id: String,
    pub agent_provider: String,
    pub voice_provider: String,
    pub voice: Option<String>,
    pub initial_instruction: String,
    pub opening: Option<String>,
    pub max_call_duration_secs: u32,
    pub vault: Option<UserCredentialVaultConfig>,
}

impl DuplexCallConfig {
    pub fn new(
        call_id: impl Into<String>,
        modem_id: impl Into<String>,
        caller_number: impl Into<String>,
        direction: ModemCallDirection,
        owner_id: impl Into<String>,
        room_session_id: impl Into<String>,
        agent_id: impl Into<String>,
        agent_provider: impl Into<String>,
        voice_provider: impl Into<String>,
        initial_instruction: impl Into<String>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            modem_id: modem_id.into(),
            caller_number: caller_number.into(),
            direction,
            owner_id: owner_id.into(),
            room_session_id: room_session_id.into(),
            agent_id: agent_id.into(),
            agent_provider: agent_provider.into(),
            voice_provider: voice_provider.into(),
            voice: None,
            initial_instruction: initial_instruction.into(),
            opening: None,
            max_call_duration_secs: DEFAULT_MAX_CALL_DURATION_SECS,
            vault: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplexCallTranscriptSpeaker {
    Caller,
    VoiceModel,
    SupervisorGuidance,
    CallAgentTool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexCallTranscriptLine {
    pub seq: u64,
    pub at_ms: u64,
    pub speaker: DuplexCallTranscriptSpeaker,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DuplexCallState {
    Active,
    HandedOverToPerson,
    HungUp,
    MaxDurationReached,
    VoiceStopped { reason: Option<String> },
}

impl DuplexCallState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Live supervision events emitted by an active full-duplex call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexCallEvent {
    Transcript(DuplexCallTranscriptLine),
    GuidanceApplied {
        text: String,
        count: usize,
    },
    FirstAudioEmitted {
        latency_ms: u64,
    },
    BargeIn {
        count: usize,
    },
    AgentToolCompleted {
        call_id: String,
        prompt: String,
        reply: String,
    },
    StateChanged(DuplexCallState),
}

/// Non-secret audit record for a full-duplex agent call (no raw audio stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexCallAudit {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: ModemCallDirection,
    pub voice_mode: String,
    pub voice_provider: String,
    pub agent_provider: String,
    pub room_session_id: String,
    pub agent_id: String,
    pub duplex_session_id: String,
    pub input_sample_rate_hz: u32,
    pub initial_instruction: String,
    pub guidance_history: Vec<String>,
    pub guidance_applied_count: usize,
    pub first_audio_latency_ms: Option<u64>,
    pub barge_in_count: usize,
    pub delegated_questions_count: usize,
    pub outbound_pcm_bytes: usize,
    pub inbound_pcm_bytes: usize,
    pub state: DuplexCallState,
    pub summary: Option<String>,
    pub transcript: Vec<DuplexCallTranscriptLine>,
}

struct DuplexCallInnerState {
    started_at: Instant,
    first_caller_audio_at: Option<Instant>,
    guidance_history: Vec<String>,
    guidance_applied_count: usize,
    first_audio_latency_ms: Option<u64>,
    barge_in_count: usize,
    delegated_questions_count: usize,
    outbound_pcm_bytes: usize,
    inbound_pcm_bytes: usize,
    state: DuplexCallState,
    summary: Option<String>,
    transcript: Vec<DuplexCallTranscriptLine>,
}

impl DuplexCallInnerState {
    fn push_transcript(
        &mut self,
        speaker: DuplexCallTranscriptSpeaker,
        raw_text: &str,
    ) -> Option<DuplexCallTranscriptLine> {
        let cleaned = crate::secret_redaction::redact_secrets(raw_text.trim()).into_owned();
        if cleaned.is_empty() {
            return None;
        }
        let seq = self.transcript.len() as u64 + 1;
        let line = DuplexCallTranscriptLine {
            seq,
            at_ms: crate::session::unix_epoch_ms(),
            speaker,
            text: cleaned,
        };
        self.transcript.push(line.clone());
        Some(line)
    }
}

/// Builds the full system instructions for the live voice model on a phone call,
/// combining mandatory disclosure, caller/owner instructions, and cumulative guidance.
pub fn build_call_voice_instructions(
    direction: ModemCallDirection,
    caller_number: &str,
    initial_instruction: &str,
    opening: Option<&str>,
    guidance_history: &[String],
) -> String {
    let disclosure = match direction {
        ModemCallDirection::Incoming => CALL_DISCLOSURE_INCOMING,
        ModemCallDirection::Outgoing => CALL_DISCLOSURE_OUTGOING,
    };
    let mut lines = vec![
        "You are the full-duplex live voice engine speaking on a phone call on behalf of the owner, supervised by the designated Chariox Call Agent.".to_owned(),
        format!("Start the conversation with this exact disclosure before anything else: \"{disclosure}\""),
    ];
    if let Some(opening) = opening.map(str::trim).filter(|value| !value.is_empty()) {
        lines.push(format!(
            "Immediately after the disclosure, say: \"{opening}\""
        ));
    }
    lines.push(format!(
        "Call context: direction={direction:?}, remote_number={caller_number}."
    ));
    let trimmed_instruction = initial_instruction.trim();
    if !trimmed_instruction.is_empty() {
        lines.push(format!(
            "Owner instruction for this call: {trimmed_instruction}"
        ));
    }
    lines.push(
        "Speak naturally, concisely, and stop immediately if the caller interrupts you. Use ask_chariox_agent whenever the caller asks a question requiring tools, files, calendar/account context, or an owner decision."
            .to_owned(),
    );
    lines.push(
        "The supervising Call Agent may inject mid-call guidance directives. Follow them immediately without mentioning or reading the directive header aloud."
            .to_owned(),
    );
    if !guidance_history.is_empty() {
        lines.push("Active mid-call supervisor guidance (newest last):".to_owned());
        for note in guidance_history {
            lines.push(format!("- {note}"));
        }
    }
    lines.join("\n")
}

/// Running full-duplex call session managed under [`CallService`] and [`DuplexSessionManager`].
pub struct DuplexCallHandle {
    config: DuplexCallConfig,
    duplex_session_id: String,
    input_sample_rate_hz: u32,
    calls: Arc<CallService>,
    duplex_sessions: Arc<DuplexSessionManager>,
    sink: Arc<dyn CallAudioSink>,
    state: Arc<Mutex<DuplexCallInnerState>>,
    guidance_gate: tokio::sync::Mutex<()>,
    events_tx: broadcast::Sender<DuplexCallEvent>,
    stop_pump_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl DuplexCallHandle {
    /// Starts a live full-duplex call session backed by `duplex_sessions`,
    /// pumping downlink audio to `sink` and live supervision events to subscribers.
    pub async fn start(
        calls: Arc<CallService>,
        duplex_sessions: Arc<DuplexSessionManager>,
        config: DuplexCallConfig,
        invoker: Arc<dyn AgentToolInvoker>,
        sink: Arc<dyn CallAudioSink>,
    ) -> Result<Self, DaemonError> {
        let max_duration = config
            .max_call_duration_secs
            .clamp(MIN_CALL_DURATION_SECS, MAX_CALL_DURATION_SECS);
        let mut config = config;
        config.max_call_duration_secs = max_duration;

        let instructions = build_call_voice_instructions(
            config.direction,
            &config.caller_number,
            &config.initial_instruction,
            config.opening.as_deref(),
            &[],
        );

        let started = duplex_sessions
            .start_session(StartDuplexSessionRequest {
                owner_id: config.owner_id.clone(),
                provider_id: config.voice_provider.clone(),
                room_session_id: config.room_session_id.clone(),
                agent_id: config.agent_id.clone(),
                voice: config.voice.clone(),
                instructions: Some(instructions),
                vault: config.vault.clone(),
                invoker,
            })
            .await?;

        let duplex_session_id = started.summary.session_id.clone();
        let input_sample_rate_hz = started.summary.input_sample_rate_hz;
        let state = Arc::new(Mutex::new(DuplexCallInnerState {
            started_at: Instant::now(),
            first_caller_audio_at: None,
            guidance_history: Vec::new(),
            guidance_applied_count: 0,
            first_audio_latency_ms: None,
            barge_in_count: 0,
            delegated_questions_count: 0,
            outbound_pcm_bytes: 0,
            inbound_pcm_bytes: 0,
            state: DuplexCallState::Active,
            summary: None,
            transcript: Vec::new(),
        }));
        let (events_tx, _) = broadcast::channel(CALL_EVENT_BUFFER);
        let (stop_pump_tx, stop_pump_rx) = oneshot::channel();

        let pump_calls = Arc::clone(&calls);
        let pump_duplex = Arc::clone(&duplex_sessions);
        let pump_sink = Arc::clone(&sink);
        let pump_state = Arc::clone(&state);
        let pump_events = events_tx.clone();
        let pump_owner_id = config.owner_id.clone();
        let pump_session_id = duplex_session_id.clone();
        let pump_modem_id = config.modem_id.clone();
        let pump_call_id = config.call_id.clone();
        let max_duration_dur = Duration::from_secs(u64::from(config.max_call_duration_secs));

        tokio::spawn(run_duplex_call_pump(
            started.actions,
            stop_pump_rx,
            max_duration_dur,
            pump_calls,
            pump_duplex,
            pump_sink,
            pump_state,
            pump_events,
            pump_owner_id,
            pump_session_id,
            pump_modem_id,
            pump_call_id,
        ));

        Ok(Self {
            config,
            duplex_session_id,
            input_sample_rate_hz,
            calls,
            duplex_sessions,
            sink,
            state,
            guidance_gate: tokio::sync::Mutex::new(()),
            events_tx,
            stop_pump_tx: Mutex::new(Some(stop_pump_tx)),
        })
    }

    pub fn call_id(&self) -> &str {
        &self.config.call_id
    }

    pub fn modem_id(&self) -> &str {
        &self.config.modem_id
    }

    pub fn duplex_session_id(&self) -> &str {
        &self.duplex_session_id
    }

    pub fn input_sample_rate_hz(&self) -> u32 {
        self.input_sample_rate_hz
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<DuplexCallEvent> {
        self.events_tx.subscribe()
    }

    pub fn is_active(&self) -> bool {
        lock_inner(&self.state).state.is_active()
    }

    pub fn transcript_after(&self, after_seq: u64) -> Vec<DuplexCallTranscriptLine> {
        lock_inner(&self.state)
            .transcript
            .iter()
            .filter(|line| line.seq > after_seq)
            .cloned()
            .collect()
    }

    pub fn audit(&self) -> DuplexCallAudit {
        let guard = lock_inner(&self.state);
        DuplexCallAudit {
            call_id: self.config.call_id.clone(),
            modem_id: self.config.modem_id.clone(),
            caller_number: self.config.caller_number.clone(),
            direction: self.config.direction,
            voice_mode: "duplex".to_owned(),
            voice_provider: self.config.voice_provider.clone(),
            agent_provider: self.config.agent_provider.clone(),
            room_session_id: self.config.room_session_id.clone(),
            agent_id: self.config.agent_id.clone(),
            duplex_session_id: self.duplex_session_id.clone(),
            input_sample_rate_hz: self.input_sample_rate_hz,
            initial_instruction: self.config.initial_instruction.clone(),
            guidance_history: guard.guidance_history.clone(),
            guidance_applied_count: guard.guidance_applied_count,
            first_audio_latency_ms: guard.first_audio_latency_ms,
            barge_in_count: guard.barge_in_count,
            delegated_questions_count: guard.delegated_questions_count,
            outbound_pcm_bytes: guard.outbound_pcm_bytes,
            inbound_pcm_bytes: guard.inbound_pcm_bytes,
            state: guard.state.clone(),
            summary: guard.summary.clone(),
            transcript: guard.transcript.clone(),
        }
    }

    /// Streams one 16 kHz mono s16le caller audio frame to the live voice model,
    /// resampling to the provider's uplink rate (`24 kHz` OpenAI / `16 kHz` Gemini).
    pub async fn feed_caller_pcm16(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        let elapsed_secs = {
            let mut guard = lock_inner(&self.state);
            if !guard.state.is_active() {
                return Err(super::refuse(
                    "calls_duplex_not_active",
                    "Cannot stream caller audio: the full-duplex call voice engine is no longer active.",
                    false,
                ));
            }
            if guard.first_caller_audio_at.is_none() {
                guard.first_caller_audio_at = Some(Instant::now());
            }
            guard.inbound_pcm_bytes += pcm_16khz_s16le.len();
            guard.started_at.elapsed().as_secs()
        };

        if elapsed_secs >= u64::from(self.config.max_call_duration_secs) {
            self.finish_for_max_duration().await?;
            return Err(super::refuse(
                "calls_max_duration_reached",
                "Call reached its maximum duration limit and was hung up.",
                false,
            ));
        }

        let resampled = resample_pcm16_linear(
            pcm_16khz_s16le,
            DEFAULT_CALL_SAMPLE_RATE_HZ,
            self.input_sample_rate_hz,
        );
        for chunk in resampled.chunks(MAX_DUPLEX_AUDIO_CHUNK_BYTES) {
            self.duplex_sessions
                .send_audio_pcm16(&self.config.owner_id, &self.duplex_session_id, chunk)
                .await?;
        }
        Ok(())
    }

    /// Sends mid-call supervision guidance from the designated Call Agent to the
    /// live voice model so its next spoken response reflects the new instruction.
    pub async fn inject_guidance(&self, text: &str, speak_now: bool) -> Result<(), DaemonError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(super::refuse(
                "calls_empty_guidance",
                "Call guidance must not be empty.",
                false,
            ));
        }
        let _gate = self.guidance_gate.lock().await;
        let redacted = crate::secret_redaction::redact_secrets(trimmed).into_owned();
        let updated_instructions = {
            let guard = lock_inner(&self.state);
            if !guard.state.is_active() {
                return Err(super::refuse(
                    "calls_duplex_not_active",
                    "Cannot steer the voice model: the full-duplex call is no longer active.",
                    false,
                ));
            }
            let mut next_history = guard.guidance_history.clone();
            next_history.push(redacted.clone());
            build_call_voice_instructions(
                self.config.direction,
                &self.config.caller_number,
                &self.config.initial_instruction,
                self.config.opening.as_deref(),
                &next_history,
            )
        };

        let guidance = DuplexGuidance::new(redacted.clone())
            .with_updated_instructions(updated_instructions)
            .with_speak_now(speak_now);
        self.duplex_sessions
            .send_guidance(&self.config.owner_id, &self.duplex_session_id, guidance)
            .await?;

        let maybe_line = {
            let mut guard = lock_inner(&self.state);
            guard.guidance_history.push(redacted.clone());
            guard.push_transcript(DuplexCallTranscriptSpeaker::SupervisorGuidance, &redacted)
        };
        if let Some(line) = maybe_line {
            let _ = self.events_tx.send(DuplexCallEvent::Transcript(line));
        }
        Ok(())
    }

    /// Hands the call back to the person: immediately stops voice-model audio,
    /// cancels any in-flight reply, closes the duplex WebSocket, and leaves the
    /// underlying modem call active so the person can speak directly.
    pub async fn hand_over(&self) -> Result<DuplexCallAudit, DaemonError> {
        let transitioned = {
            let mut guard = lock_inner(&self.state);
            if guard.state.is_active() {
                guard.state = DuplexCallState::HandedOverToPerson;
                true
            } else {
                false
            }
        };
        self.sink.stop_playback()?;
        self.signal_pump_stop();
        let _ = self
            .duplex_sessions
            .barge_in(&self.config.owner_id, &self.duplex_session_id)
            .await;
        let _ = self
            .duplex_sessions
            .stop_session(&self.config.owner_id, &self.duplex_session_id)
            .await;
        if transitioned {
            let _ = self.events_tx.send(DuplexCallEvent::StateChanged(
                DuplexCallState::HandedOverToPerson,
            ));
        }
        Ok(self.audit())
    }

    /// Ends the call completely: stops voice-model audio, closes the duplex WebSocket,
    /// hangs up the modem call and tears down its audio bridge, and records the summary.
    pub async fn hang_up(&self, summary: Option<String>) -> Result<DuplexCallAudit, DaemonError> {
        let transitioned = {
            let mut guard = lock_inner(&self.state);
            if let Some(summary_text) = summary
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                guard.summary =
                    Some(crate::secret_redaction::redact_secrets(summary_text).into_owned());
            }
            if guard.state.is_active() {
                guard.state = DuplexCallState::HungUp;
                true
            } else {
                false
            }
        };
        self.sink.stop_playback()?;
        self.signal_pump_stop();
        let _ = self
            .duplex_sessions
            .stop_session(&self.config.owner_id, &self.duplex_session_id)
            .await;
        let hangup_result = self
            .calls
            .hangup_call(&self.config.modem_id, &self.config.call_id)
            .await;
        if transitioned {
            let _ = self
                .events_tx
                .send(DuplexCallEvent::StateChanged(DuplexCallState::HungUp));
        }
        if let Err(error) = hangup_result {
            if !super::is_call_already_gone_error(&error) {
                return Err(error);
            }
        }
        Ok(self.audit())
    }

    async fn finish_for_max_duration(&self) -> Result<(), DaemonError> {
        let transitioned = {
            let mut guard = lock_inner(&self.state);
            if guard.state.is_active() {
                guard.state = DuplexCallState::MaxDurationReached;
                true
            } else {
                false
            }
        };
        let _ = self.sink.stop_playback();
        self.signal_pump_stop();
        let _ = self
            .duplex_sessions
            .stop_session(&self.config.owner_id, &self.duplex_session_id)
            .await;
        let _ = self
            .calls
            .hangup_call(&self.config.modem_id, &self.config.call_id)
            .await;
        if transitioned {
            let _ = self.events_tx.send(DuplexCallEvent::StateChanged(
                DuplexCallState::MaxDurationReached,
            ));
        }
        Ok(())
    }

    fn signal_pump_stop(&self) {
        if let Some(tx) = self
            .stop_pump_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
    }
}

impl Drop for DuplexCallHandle {
    fn drop(&mut self) {
        self.signal_pump_stop();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_duplex_call_pump(
    mut actions: broadcast::Receiver<DuplexAction>,
    mut stop_rx: oneshot::Receiver<()>,
    max_duration: Duration,
    calls: Arc<CallService>,
    duplex_sessions: Arc<DuplexSessionManager>,
    sink: Arc<dyn CallAudioSink>,
    state: Arc<Mutex<DuplexCallInnerState>>,
    events_tx: broadcast::Sender<DuplexCallEvent>,
    owner_id: String,
    duplex_session_id: String,
    modem_id: String,
    call_id: String,
) {
    let deadline = tokio::time::sleep(max_duration);
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            biased;
            _ = &mut stop_rx => {
                if lock_inner(&state).state.is_active() {
                    let _ = sink.stop_playback();
                    let _ = duplex_sessions.stop_session(&owner_id, &duplex_session_id).await;
                }
                break;
            }
            _ = &mut deadline => {
                let transitioned = {
                    let mut guard = lock_inner(&state);
                    if guard.state.is_active() {
                        guard.state = DuplexCallState::MaxDurationReached;
                        true
                    } else {
                        false
                    }
                };
                let _ = sink.stop_playback();
                let _ = duplex_sessions.stop_session(&owner_id, &duplex_session_id).await;
                let _ = calls.hangup_call(&modem_id, &call_id).await;
                if transitioned {
                    let _ = events_tx.send(DuplexCallEvent::StateChanged(
                        DuplexCallState::MaxDurationReached,
                    ));
                }
                break;
            }
            action_res = actions.recv() => {
                match action_res {
                    Ok(DuplexAction::PlayAudio { pcm, sample_rate_hz }) => {
                        if !lock_inner(&state).state.is_active() {
                            continue;
                        }
                        let pcm_16khz = resample_pcm16_linear(
                            &pcm,
                            sample_rate_hz,
                            DEFAULT_CALL_SAMPLE_RATE_HZ,
                        );
                        if pcm_16khz.is_empty() {
                            continue;
                        }
                        if sink.write_16khz_pcm(&pcm_16khz).is_err() {
                            let _ = sink.stop_playback();
                            let _ = duplex_sessions.stop_session(&owner_id, &duplex_session_id).await;
                            let closed = {
                                let mut guard = lock_inner(&state);
                                if guard.state.is_active() {
                                    let closed = DuplexCallState::VoiceStopped {
                                        reason: Some("Call audio sink failed during duplex playback.".to_owned()),
                                    };
                                    guard.state = closed.clone();
                                    Some(closed)
                                } else {
                                    None
                                }
                            };
                            if let Some(closed) = closed {
                                let _ = calls.hangup_call(&modem_id, &call_id).await;
                                let _ = events_tx.send(DuplexCallEvent::StateChanged(closed));
                            }
                            break;
                        }
                        let first_latency = {
                            let mut guard = lock_inner(&state);
                            guard.outbound_pcm_bytes += pcm_16khz.len();
                            if guard.first_audio_latency_ms.is_none() {
                                let origin = guard.first_caller_audio_at.unwrap_or(guard.started_at);
                                let ms = u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX);
                                guard.first_audio_latency_ms = Some(ms);
                                Some(ms)
                            } else {
                                None
                            }
                        };
                        if let Some(latency_ms) = first_latency {
                            let _ = events_tx.send(DuplexCallEvent::FirstAudioEmitted { latency_ms });
                        }
                    }
                    Ok(DuplexAction::StopPlayback) => {
                        let _ = sink.stop_playback();
                        let count = {
                            let mut guard = lock_inner(&state);
                            guard.barge_in_count += 1;
                            guard.barge_in_count
                        };
                        let _ = events_tx.send(DuplexCallEvent::BargeIn { count });
                    }
                    Ok(DuplexAction::Transcript { role, text }) => {
                        let speaker = if role.eq_ignore_ascii_case("user") {
                            DuplexCallTranscriptSpeaker::Caller
                        } else {
                            DuplexCallTranscriptSpeaker::VoiceModel
                        };
                        let maybe_line = lock_inner(&state).push_transcript(speaker, &text);
                        if let Some(line) = maybe_line {
                            let _ = events_tx.send(DuplexCallEvent::Transcript(line));
                        }
                    }
                    Ok(DuplexAction::GuidanceApplied { text }) => {
                        let count = {
                            let mut guard = lock_inner(&state);
                            guard.guidance_applied_count += 1;
                            guard.guidance_applied_count
                        };
                        let _ = events_tx.send(DuplexCallEvent::GuidanceApplied { text, count });
                    }
                    Ok(DuplexAction::AgentToolCompleted { call_id: tool_call_id, prompt, reply }) => {
                        let maybe_line = {
                            let mut guard = lock_inner(&state);
                            guard.delegated_questions_count += 1;
                            guard.push_transcript(
                                DuplexCallTranscriptSpeaker::CallAgentTool,
                                &format!("Q: {prompt} -> A: {reply}"),
                            )
                        };
                        if let Some(line) = maybe_line {
                            let _ = events_tx.send(DuplexCallEvent::Transcript(line));
                        }
                        let _ = events_tx.send(DuplexCallEvent::AgentToolCompleted {
                            call_id: tool_call_id,
                            prompt,
                            reply,
                        });
                    }
                    Ok(DuplexAction::Closed { reason }) => {
                        let _ = sink.stop_playback();
                        let _ = duplex_sessions.stop_session(&owner_id, &duplex_session_id).await;
                        let transitioned = {
                            let mut guard = lock_inner(&state);
                            if guard.state.is_active() {
                                let closed = DuplexCallState::VoiceStopped { reason: reason.clone() };
                                guard.state = closed.clone();
                                Some(closed)
                            } else {
                                None
                            }
                        };
                        if let Some(closed) = transitioned {
                            let _ = calls.hangup_call(&modem_id, &call_id).await;
                            let _ = events_tx.send(DuplexCallEvent::StateChanged(closed));
                        }
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = sink.stop_playback();
                        let _ = duplex_sessions.stop_session(&owner_id, &duplex_session_id).await;
                        let transitioned = {
                            let mut guard = lock_inner(&state);
                            if guard.state.is_active() {
                                let closed = DuplexCallState::VoiceStopped {
                                    reason: Some("Duplex voice event stream closed unexpectedly.".to_owned()),
                                };
                                guard.state = closed.clone();
                                Some(closed)
                            } else {
                                None
                            }
                        };
                        if let Some(closed) = transitioned {
                            let _ = calls.hangup_call(&modem_id, &call_id).await;
                            let _ = events_tx.send(DuplexCallEvent::StateChanged(closed));
                        }
                        break;
                    }
                }
            }
        }
    }
}

fn lock_inner(state: &Mutex<DuplexCallInnerState>) -> MutexGuard<'_, DuplexCallInnerState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
