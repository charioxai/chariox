// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bidirectional call-agent voice loop: caller VAD/barge-in, STT, agent prompt bridge,
//! spoken-text cleaning, TTS synthesis, resampling, and interruptible outbound playback.

use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::alsa_bridge::CallAudioCapture;
use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::modem::ModemCallDirection;
use super::policy::DEFAULT_MAX_CALL_DURATION_SECS;
use crate::dictation::languages::RecognitionLanguages;
use crate::dictation::streaming::{
    pcm16_rms_dbfs, BargeInDetector, BargeInEvent, StreamingPartialTracker,
    CALL_MIN_UTTERANCE_SPEECH_FRAMES, MIN_PARTIAL_DELTA_BYTES, PARTIAL_WINDOW_BYTES, SILENCE_DBFS,
    VAD_FRAME_BYTES,
};
use crate::dictation::{
    normalize_speech_pcm, parakeet_call_languages, prepare_local_samples, spoken_text,
    DictationService,
};
use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::TtsEngine;
use crate::voice::spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};

/// Maximum caller utterance buffered per turn (30 s at 16 kHz mono s16le PCM).
pub const MAX_CALLER_UTTERANCE_BYTES: usize = DEFAULT_CALL_SAMPLE_RATE_HZ as usize * 2 * 30;

/// Default outbound playback chunk size (20 ms at 16 kHz mono s16le PCM = 640 bytes).
pub const DEFAULT_OUTBOUND_FRAME_BYTES: usize = VAD_FRAME_BYTES;

/// Rolling pre-roll retained before VAD onset (300 ms = 15 frames) so quiet leading phonemes
/// on speakerphone/GSM calls are preserved.
const PRE_ROLL_BYTES: usize = VAD_FRAME_BYTES * 15;

pub type CallFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send + 'a>>;

/// Transcribes a caller utterance captured at 16 kHz mono signed 16-bit little-endian PCM.
pub trait CallTranscriber: Send + Sync {
    fn warm(&self) {}

    /// Can begin decoding after a short pause while the endpoint is still provisional.
    fn early_decode(&self) -> bool {
        false
    }

    /// Takes about as long as the person spoke, and cannot be stopped.
    fn decodes_slowly(&self) -> bool {
        false
    }

    fn transcribe_16khz_pcm<'a>(&'a self, pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String>;
}

/// Calls use the same local model, admission queue and idle timer as dictation.
pub struct LocalCallTranscriber {
    // The per-call runtime ends at hangup. The shared model's idle timer must outlive it.
    kernel: tokio::runtime::Handle,
    service: Arc<DictationService>,
    languages: RecognitionLanguages,
    /// Fixed once per press/call: true only when the better model is chosen and already warm (or
    /// the small model is absent). If the better model is cold/loading, this press uses the small
    /// model while warming the better model in the background so no press waits for loading.
    use_better: bool,
    use_parakeet: bool,
}

impl LocalCallTranscriber {
    pub fn for_phone_call(service: Arc<DictationService>, owner: &str) -> Self {
        let use_better = service.select_model_for_press();
        let use_parakeet = use_better && service.uses_parakeet();
        // Parakeet decodes its 25 languages jointly with no hint; filter remote-saved
        // unsupported codes so a call never fails on turn 1. On Whisper, pass the person's
        // configured choice on every turn so calls detect among the chosen languages per turn,
        // the same as dictation.
        let languages = if use_parakeet {
            parakeet_call_languages(service.recognition_languages(owner))
        } else {
            service.recognition_languages(owner)
        };
        Self {
            kernel: tokio::runtime::Handle::current(),
            languages,
            service,
            use_better,
            use_parakeet,
        }
    }

    pub fn model_path(&self) -> PathBuf {
        self.service.model_path()
    }
}

impl CallTranscriber for LocalCallTranscriber {
    fn warm(&self) {
        if self.use_parakeet {
            let service = self.service.clone();
            self.kernel.spawn_blocking(move || service.warm_for_call());
        }
    }

    fn early_decode(&self) -> bool {
        self.use_parakeet
    }

    fn decodes_slowly(&self) -> bool {
        crate::phone_cores::SpeechCores::default().are_few()
    }

    fn transcribe_16khz_pcm<'a>(&'a self, pcm: &'a [u8]) -> CallFuture<'a, String> {
        Box::pin(async move {
            if pcm.len() < 2 {
                return Ok(String::new());
            }
            let speech = prepare_local_samples(pcm, !self.use_parakeet);
            let heard = self
                .service
                .recognize_caller_with_model(
                    &self.kernel,
                    speech,
                    self.languages.clone(),
                    self.use_better,
                )
                .await?;
            Ok(heard.text)
        })
    }
}

/// Caller utterance context handed to the Chariox agent prompt bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAgentTurn {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: ModemCallDirection,
    pub caller_transcript: String,
}

/// Prompt callback bridging a transcribed caller turn to the Chariox agent.
pub trait CallAgentResponder: Send + Sync {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String>;
}

/// Outbound 16 kHz mono s16le call audio sink with immediate barge-in playback stop.
pub trait CallAudioSink: Send + Sync {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError>;
    fn stop_playback(&self) -> Result<(), DaemonError>;
    /// Stops what the caller hears of the words being said. The person beside the caller may hear them out.
    fn silence_line(&self) -> Result<(), DaemonError> {
        self.stop_playback()
    }
    /// Gracefully closes the current turn's playback stream after all reply frames have been
    /// enqueued so the underlying sink drains its buffered tail and exits cleanly instead of
    /// suffering idle ALSA DMA underruns between turns.
    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        Ok(())
    }
    /// Pre-opens the outbound audio sink while idle so the next reply's first frame writes
    /// without a cold-spawn stall. Implementations with nothing to pre-open keep the no-op.
    fn warm_playback(&self) -> Result<(), DaemonError> {
        Ok(())
    }
    /// Releases a drained playback handle from a completed reply while leaving an already-warm,
    /// unused handle untouched.
    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        Ok(())
    }
    /// Number of playback underruns observed by the underlying sink (for `calls.audio`).
    fn underrun_count(&self) -> u64 {
        0
    }
    /// Number of playback process spawns during the call (for `calls.audio`).
    fn spawn_count(&self) -> u64 {
        0
    }
}

#[derive(Debug, Default)]
struct BufferSinkState {
    chunks: Vec<Vec<u8>>,
    stop_count: usize,
}

/// Deterministic in-memory [`CallAudioSink`] recording emitted chunks and barge-in stops.
#[derive(Debug, Default)]
pub struct BufferCallAudioSink {
    state: Mutex<BufferSinkState>,
}

impl BufferCallAudioSink {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BufferSinkState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn chunks(&self) -> Vec<Vec<u8>> {
        self.lock().chunks.clone()
    }

    pub fn pcm_bytes(&self) -> Vec<u8> {
        let state = self.lock();
        let total: usize = state.chunks.iter().map(Vec::len).sum();
        let mut out = Vec::with_capacity(total);
        for chunk in &state.chunks {
            out.extend_from_slice(chunk);
        }
        out
    }

    pub fn total_bytes_written(&self) -> usize {
        self.lock().chunks.iter().map(Vec::len).sum()
    }

    pub fn stop_count(&self) -> usize {
        self.lock().stop_count
    }

    pub fn take_pcm_bytes(&self) -> Vec<u8> {
        let mut state = self.lock();
        let chunks = std::mem::take(&mut state.chunks);
        let total: usize = chunks.iter().map(Vec::len).sum();
        let mut out = Vec::with_capacity(total);
        for chunk in chunks {
            out.extend_from_slice(&chunk);
        }
        out
    }

    pub fn reset(&self) {
        let mut state = self.lock();
        state.chunks.clear();
        state.stop_count = 0;
    }
}

impl CallAudioSink for BufferCallAudioSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        if !pcm_16khz_s16le.is_empty() {
            self.lock().chunks.push(pcm_16khz_s16le.to_vec());
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        self.lock().stop_count += 1;
        Ok(())
    }
}

/// Resamples mono signed 16-bit little-endian PCM from `from_hz` to `to_hz` using the
/// anti-aliased windowed-sinc filter (row 1335). Odd trailing bytes are ignored safely.
pub fn resample_pcm16_linear(pcm: &[u8], from_hz: u32, to_hz: u32) -> Vec<u8> {
    super::resampler::resample_pcm16(pcm, from_hz, to_hz)
}

/// The sentences a greeting is said in, as [`CallAgentSession`] asks its voice for them.
pub fn greeting_sentences(greeting: &str) -> Vec<String> {
    split_spoken_sentences(&prepare_spoken_text(greeting, DEFAULT_MAX_SPOKEN_CHARS).text)
}

/// Default spoken fallback when the agent's model cannot be reached (for example on a 2G call
/// with packet data detached and Wi-Fi off).
pub const DEFAULT_OFFLINE_FALLBACK_REPLY: &str =
    "I cannot reach the assistant right now. Please leave a message and I will pass it along.";

/// Speaker role for a live call transcript update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallTranscriptSpeaker {
    Caller,
    Agent,
}

/// Live partial or final transcript update emitted during an active agent call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallTranscriptEvent {
    pub call_id: String,
    pub sequence: u64,
    pub speaker: CallTranscriptSpeaker,
    pub text: String,
    pub stable_prefix: String,
    pub is_final: bool,
}

/// Receives live partial and final transcript updates as a phone call progresses.
pub trait CallTranscriptObserver: Send + Sync {
    fn on_transcript(&self, event: CallTranscriptEvent);
}

/// Deterministic in-memory [`CallTranscriptObserver`] for tests and live drills.
#[derive(Debug, Default)]
pub struct VecTranscriptObserver {
    events: Mutex<Vec<CallTranscriptEvent>>,
}

impl VecTranscriptObserver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> Vec<CallTranscriptEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl CallTranscriptObserver for VecTranscriptObserver {
    fn on_transcript(&self, event: CallTranscriptEvent) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
    }
}

/// Splits cleaned spoken prose into short sentences so sentence 1 starts playing immediately
/// while later sentences synthesize lazily and can be dropped untouched on barge-in.
pub fn split_spoken_sentences(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut sentences = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = trimmed.chars().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let ch = chars[idx];
        current.push(ch);
        let at_boundary = matches!(ch, '.' | '!' | '?')
            && (idx + 1 == chars.len() || chars[idx + 1].is_whitespace());
        if at_boundary {
            let chunk = current.trim();
            if !chunk.is_empty() {
                sentences.push(chunk.to_string());
            }
            current.clear();
            while idx + 1 < chars.len() && chars[idx + 1].is_whitespace() {
                idx += 1;
            }
        }
        idx += 1;
    }
    let tail = current.trim();
    if !tail.is_empty() {
        sentences.push(tail.to_string());
    }
    sentences
}

/// Applies peak-safe utterance-level AGC to lift quiet speakerphone speech toward `-18 dBFS` RMS
/// before recognition. Returns the applied gain in dB (`0.0` when unchanged).
pub fn normalize_call_pcm(samples: &mut [f32]) -> f32 {
    normalize_speech_pcm(samples)
}

/// Computes peak amplitude in dBFS for 16-bit signed little-endian PCM.
fn pcm16_peak_dbfs(pcm: &[u8]) -> f32 {
    let samples = pcm.as_chunks::<2>().0;
    if samples.is_empty() {
        return SILENCE_DBFS;
    }
    let peak = samples
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)).abs() / 32768.0)
        .fold(0.0_f32, f32::max);
    if peak <= 0.0 {
        return SILENCE_DBFS;
    }
    (20.0 * peak.log10()).clamp(SILENCE_DBFS, 0.0)
}

/// Opt-in, call-scoped audio diagnostics switch (row 1083). Off by default; never logs transcript
/// text or writes audio to disk unless explicitly enabled for local debugging.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallAudioDebugConfig {
    pub enabled: bool,
    /// Optional local directory for temporary per-utterance 16 kHz WAV dumps (delete after analysis).
    pub dump_dir: Option<PathBuf>,
}

impl CallAudioDebugConfig {
    pub fn from_env_for_call(call_id: &str) -> Self {
        let Some(raw) = std::env::var("CHARIOX_CALL_AUDIO_DEBUG").ok() else {
            return Self::default();
        };
        let flag = raw.trim();
        let enabled = matches!(
            flag.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "all"
        ) || (!flag.is_empty() && flag == call_id);
        if !enabled {
            return Self::default();
        }
        let dump_dir = std::env::var_os("CHARIOX_CALL_AUDIO_DEBUG_DIR")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty());
        Self { enabled, dump_dir }
    }
}

fn write_debug_utterance_wav(dir: &Path, call_id: &str, utterance_index: u64, pcm: &[u8]) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let safe_id: String = call_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("call-{safe_id}-u{utterance_index:03}.wav"));
    let data_len = u32::try_from(pcm.len() & !1).unwrap_or(u32::MAX - 36);
    let riff_len = 36u32.saturating_add(data_len);
    let sample_rate = DEFAULT_CALL_SAMPLE_RATE_HZ;
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm[..data_len as usize]);
    if std::fs::write(&path, &wav).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

/// Configuration for a [`CallAgentSession`].
#[derive(Debug, Clone)]
pub struct CallAgentConfig {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: ModemCallDirection,
    pub max_call_duration_secs: u32,
    pub voice_dir: PathBuf,
    pub voice: VoiceSpec,
    pub max_spoken_chars: usize,
    pub max_utterance_bytes: usize,
    pub outbound_chunk_bytes: usize,
    /// Minimum active 20 ms speech frames required before recognition on a call utterance.
    pub min_utterance_speech_frames: usize,
    /// When `true`, runs partial recognition passes every [`MIN_PARTIAL_DELTA_BYTES`] while the
    /// caller speaks and emits live updates to any attached [`CallTranscriptObserver`].
    pub streaming_partials: bool,
    /// Optional plain spoken fallback when the agent responder fails with a retryable error
    /// (such as no mobile data during a 2G cellular call).
    pub offline_fallback_reply: Option<String>,
    /// Call-scoped audio diagnostics switch (off by default).
    pub audio_debug: CallAudioDebugConfig,
}

impl CallAgentConfig {
    pub fn new(
        call_id: impl Into<String>,
        modem_id: impl Into<String>,
        caller_number: impl Into<String>,
        direction: ModemCallDirection,
        voice_dir: PathBuf,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            modem_id: modem_id.into(),
            caller_number: caller_number.into(),
            direction,
            max_call_duration_secs: DEFAULT_MAX_CALL_DURATION_SECS,
            voice_dir,
            voice: VoiceSpec::default_en(),
            max_spoken_chars: DEFAULT_MAX_SPOKEN_CHARS,
            max_utterance_bytes: MAX_CALLER_UTTERANCE_BYTES,
            outbound_chunk_bytes: DEFAULT_OUTBOUND_FRAME_BYTES,
            min_utterance_speech_frames: CALL_MIN_UTTERANCE_SPEECH_FRAMES,
            streaming_partials: false,
            offline_fallback_reply: None,
            audio_debug: CallAudioDebugConfig::default(),
        }
    }
}

/// Event emitted by [`CallAgentSession::feed_caller_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallLoopEvent {
    Silent,
    SpeechStarted,
    Listening,
    BargeInInterrupted,
    EmptyTranscript,
    TurnCompleted {
        caller_transcript: String,
        spoken_reply: String,
        outbound_pcm_bytes: usize,
        barge_in_count: usize,
    },
    MaxDurationReached,
}

/// Result of writing a single outbound TTS chunk via [`CallAgentSession::step_outbound_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundFrameResult {
    Idle,
    FrameWritten {
        bytes_written: usize,
        remaining_bytes: usize,
    },
}

/// Metadata returned when an agent reply is synthesized and queued for chunked playback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedOutboundReply {
    pub spoken_reply: String,
    pub outbound_pcm_bytes: usize,
}

/// Outcome of [`CallAgentSession::stream_reply_interruptible`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptibleReplyOutcome {
    pub spoken_reply: String,
    pub total_outbound_bytes: usize,
    pub emitted_bytes: usize,
    pub interrupted: bool,
    pub event: CallLoopEvent,
}

/// Bidirectional voice conversation loop for one active phone call.
pub struct CallAgentSession {
    config: CallAgentConfig,
    transcriber: Arc<dyn CallTranscriber>,
    responder: Arc<dyn CallAgentResponder>,
    tts_engine: Arc<dyn TtsEngine>,
    sink: Arc<dyn CallAudioSink>,
    transcript_observer: Option<Arc<dyn CallTranscriptObserver>>,
    partial_tracker: StreamingPartialTracker,
    utterance_generation: u64,
    last_partial_bytes: usize,
    next_transcript_seq: u64,
    vad: BargeInDetector,
    pre_roll: Vec<u8>,
    utterance_pcm: Vec<u8>,
    outbound_pcm: Vec<u8>,
    outbound_offset: usize,
    pending_outbound_sentences: VecDeque<String>,
    agent_speaking: bool,
    /// True after at least one outbound frame was written for the current reply and before
    /// `finish_turn_playback` or `abort_outbound_playback` closes it.
    turn_playback_active: bool,
    /// True while the initial opening disclosure is still synthesizing and no outbound audio frame
    /// has played yet: ambient noise or an early "hello?" must not abort the greeting into silence.
    opening_greeting_pending: bool,
    barge_in_count: usize,
    debug_utterance_index: u64,
    pending_utterance_finish: bool,
    early: Option<tokio::task::JoinHandle<Result<String, DaemonError>>>,
    partial: Option<tokio::task::JoinHandle<Result<String, DaemonError>>>,
    ended: bool,
}

impl CallAgentSession {
    pub fn new(
        config: CallAgentConfig,
        transcriber: Arc<dyn CallTranscriber>,
        responder: Arc<dyn CallAgentResponder>,
        tts_engine: Arc<dyn TtsEngine>,
        sink: Arc<dyn CallAudioSink>,
    ) -> Self {
        Self {
            config,
            transcriber,
            responder,
            tts_engine,
            sink,
            transcript_observer: None,
            partial_tracker: StreamingPartialTracker::new(),
            utterance_generation: 1,
            last_partial_bytes: 0,
            next_transcript_seq: 1,
            vad: BargeInDetector::for_phone_call(),
            pre_roll: Vec::with_capacity(PRE_ROLL_BYTES),
            utterance_pcm: Vec::new(),
            outbound_pcm: Vec::new(),
            outbound_offset: 0,
            pending_outbound_sentences: VecDeque::new(),
            agent_speaking: false,
            turn_playback_active: false,
            opening_greeting_pending: false,
            barge_in_count: 0,
            debug_utterance_index: 0,
            pending_utterance_finish: false,
            early: None,
            partial: None,
            ended: false,
        }
    }

    pub fn with_vad(mut self, vad: BargeInDetector) -> Self {
        self.vad = vad;
        self
    }

    pub fn with_transcript_observer(mut self, observer: Arc<dyn CallTranscriptObserver>) -> Self {
        self.transcript_observer = Some(observer);
        self
    }

    pub fn is_agent_speaking(&self) -> bool {
        self.agent_speaking
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    pub fn barge_in_count(&self) -> usize {
        self.barge_in_count
    }

    pub fn remaining_outbound_bytes(&self) -> usize {
        self.outbound_pcm.len().saturating_sub(self.outbound_offset)
    }

    pub fn pending_sentence_count(&self) -> usize {
        self.pending_outbound_sentences.len()
    }

    pub fn buffered_utterance_bytes(&self) -> usize {
        self.utterance_pcm.len()
    }

    /// Queues already-resampled 16 kHz mono s16le PCM for paced outbound playback.
    pub fn enqueue_outbound_pcm(&mut self, mut pcm_16khz_s16le: Vec<u8>) {
        if self.ended {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.pending_outbound_sentences.clear();
            self.agent_speaking = false;
            return;
        }
        if !pcm_16khz_s16le.len().is_multiple_of(2) {
            pcm_16khz_s16le.pop();
        }
        self.outbound_offset = 0;
        self.agent_speaking =
            !pcm_16khz_s16le.is_empty() || !self.pending_outbound_sentences.is_empty();
        self.outbound_pcm = pcm_16khz_s16le;
    }

    /// Cleans, splits into sentences, synthesizes the first sentence immediately, and queues
    /// remaining sentences for lazy on-demand synthesis via [`Self::step_outbound_streaming`].
    pub async fn start_reply_playback(
        &mut self,
        raw_reply: &str,
    ) -> Result<PreparedOutboundReply, DaemonError> {
        if self.ended {
            self.abort_outbound_playback()?;
            return Ok(PreparedOutboundReply {
                spoken_reply: String::new(),
                outbound_pcm_bytes: 0,
            });
        }
        let spoken = prepare_spoken_text(raw_reply, self.config.max_spoken_chars);
        if spoken.text.is_empty() {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.pending_outbound_sentences.clear();
            self.agent_speaking = false;
            return Ok(PreparedOutboundReply {
                spoken_reply: String::new(),
                outbound_pcm_bytes: 0,
            });
        }
        let sentences = split_spoken_sentences(&spoken.text);
        let mut iter = sentences.into_iter();
        let Some(first_sentence) = iter.next() else {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.pending_outbound_sentences.clear();
            self.agent_speaking = false;
            return Ok(PreparedOutboundReply {
                spoken_reply: String::new(),
                outbound_pcm_bytes: 0,
            });
        };
        self.pending_outbound_sentences = iter.collect();
        let pcm_16khz = self.synthesize_16khz(&first_sentence).await?;
        let outbound_pcm_bytes = pcm_16khz.len();
        self.enqueue_outbound_pcm(pcm_16khz);
        self.emit_transcript(
            CallTranscriptSpeaker::Agent,
            &spoken.text,
            &spoken.text,
            true,
        );
        Ok(PreparedOutboundReply {
            spoken_reply: spoken.text,
            outbound_pcm_bytes,
        })
    }

    /// Writes the next outbound TTS chunk to the sink and updates `agent_speaking`.
    pub fn step_outbound_frame(&mut self) -> Result<OutboundFrameResult, DaemonError> {
        self.step_outbound_frame_with_in_flight(false)
    }

    /// Writes the next outbound TTS chunk, keeping the playback stream open when another
    /// sentence of the same reply is still queued or synthesizing in the background.
    pub fn step_outbound_frame_with_in_flight(
        &mut self,
        has_in_flight_tts: bool,
    ) -> Result<OutboundFrameResult, DaemonError> {
        if self.ended {
            self.abort_outbound_playback()?;
            return Ok(OutboundFrameResult::Idle);
        }
        if !self.agent_speaking || self.outbound_offset >= self.outbound_pcm.len() {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.agent_speaking = has_in_flight_tts || !self.pending_outbound_sentences.is_empty();
            return Ok(OutboundFrameResult::Idle);
        }

        let chunk_size = self.config.outbound_chunk_bytes.max(2) & !1;
        let end = (self.outbound_offset + chunk_size).min(self.outbound_pcm.len());
        let bytes_written = {
            let chunk = &self.outbound_pcm[self.outbound_offset..end];
            self.sink.write_16khz_pcm(chunk)?;
            chunk.len()
        };
        self.opening_greeting_pending = false;
        self.turn_playback_active = true;
        self.outbound_offset = end;

        let remaining_bytes = self.outbound_pcm.len().saturating_sub(self.outbound_offset);
        if remaining_bytes == 0 {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            let more_sentences = has_in_flight_tts || !self.pending_outbound_sentences.is_empty();
            self.agent_speaking = more_sentences;
            if !more_sentences {
                self.finish_outbound_playback()?;
            }
        }

        Ok(OutboundFrameResult::FrameWritten {
            bytes_written,
            remaining_bytes,
        })
    }

    /// Finishes the current playback turn once after all sentences and background TTS finish.
    pub fn finish_outbound_playback(&mut self) -> Result<(), DaemonError> {
        if std::mem::take(&mut self.turn_playback_active) {
            self.sink.finish_turn_playback()?;
        }
        Ok(())
    }

    /// Writes the next outbound TTS chunk, synthesizing the next queued sentence lazily once the
    /// current sentence finishes playing (unless barge-in cleared the queue).
    pub async fn step_outbound_streaming(&mut self) -> Result<OutboundFrameResult, DaemonError> {
        if self.ended {
            self.abort_outbound_playback()?;
            return Ok(OutboundFrameResult::Idle);
        }
        while self.outbound_offset >= self.outbound_pcm.len() {
            let Some(next_sentence) = self.pending_outbound_sentences.pop_front() else {
                self.outbound_pcm.clear();
                self.outbound_offset = 0;
                self.agent_speaking = false;
                return Ok(OutboundFrameResult::Idle);
            };
            let pcm_16khz = self.synthesize_16khz(&next_sentence).await?;
            if !pcm_16khz.is_empty() {
                self.enqueue_outbound_pcm(pcm_16khz);
                break;
            }
        }
        self.step_outbound_frame()
    }

    /// Streams a synthesized agent reply chunk-by-chunk while interleaving caller RX frames so
    /// caller speech interrupts playback before remaining outbound chunks or sentences reach the sink.
    pub async fn stream_reply_interruptible(
        &mut self,
        raw_reply: &str,
        caller_rx_frames: &[&[u8]],
        elapsed_secs: u64,
    ) -> Result<InterruptibleReplyOutcome, DaemonError> {
        if self.ended || elapsed_secs >= u64::from(self.config.max_call_duration_secs) {
            self.end_call_for_max_duration()?;
            return Ok(InterruptibleReplyOutcome {
                spoken_reply: String::new(),
                total_outbound_bytes: 0,
                emitted_bytes: 0,
                interrupted: false,
                event: CallLoopEvent::MaxDurationReached,
            });
        }
        let prepared = self.start_reply_playback(raw_reply).await?;
        let mut emitted_bytes = 0usize;
        let mut last_event = CallLoopEvent::Silent;

        for frame in caller_rx_frames {
            if let OutboundFrameResult::FrameWritten { bytes_written, .. } =
                self.step_outbound_streaming().await?
            {
                emitted_bytes += bytes_written;
            }
            let event = self.feed_caller_frame(frame, elapsed_secs).await?;
            last_event = event.clone();
            if matches!(
                event,
                CallLoopEvent::BargeInInterrupted | CallLoopEvent::MaxDurationReached
            ) {
                return Ok(InterruptibleReplyOutcome {
                    spoken_reply: prepared.spoken_reply,
                    total_outbound_bytes: prepared.outbound_pcm_bytes,
                    emitted_bytes,
                    interrupted: matches!(event, CallLoopEvent::BargeInInterrupted),
                    event,
                });
            }
        }

        while let OutboundFrameResult::FrameWritten { bytes_written, .. } =
            self.step_outbound_streaming().await?
        {
            emitted_bytes += bytes_written;
        }

        Ok(InterruptibleReplyOutcome {
            spoken_reply: prepared.spoken_reply,
            total_outbound_bytes: prepared.outbound_pcm_bytes,
            emitted_bytes,
            interrupted: false,
            event: last_event,
        })
    }

    /// Processes one 16 kHz mono s16le caller audio frame, handling max call duration,
    /// barge-in interruption, utterance buffering, STT, agent reply, spoken-text cleaning,
    /// TTS synthesis, and outbound sink emission.
    pub async fn feed_caller_frame(
        &mut self,
        pcm_16khz_frame: &[u8],
        elapsed_secs: u64,
    ) -> Result<CallLoopEvent, DaemonError> {
        match self.ingest_frame(pcm_16khz_frame, elapsed_secs)? {
            FrameAction::Event(event) => {
                if event == CallLoopEvent::Listening {
                    if self.transcriber.early_decode() {
                        self.advance_caller_caption().await;
                    } else {
                        self.maybe_emit_streaming_partial().await?;
                    }
                }
                Ok(event)
            }
            FrameAction::Transcribe => {
                let text = self.take_transcription().await?;
                self.deliver_transcript(text).await
            }
        }
    }

    pub fn ingest_frame(
        &mut self,
        pcm_16khz_frame: &[u8],
        elapsed_secs: u64,
    ) -> Result<FrameAction, DaemonError> {
        if self.ended || elapsed_secs >= u64::from(self.config.max_call_duration_secs) {
            self.end_call_for_max_duration()?;
            return Ok(FrameAction::Event(CallLoopEvent::MaxDurationReached));
        }

        // Use feed_pcm_events so oversized chunks containing both onset and hangover silence
        // never leave a stale deferred SpeechEnded behind in BargeInDetector.
        let events = self.vad.feed_pcm_events(pcm_16khz_frame);
        let saw_onset = events.contains(&BargeInEvent::SpeechOnset);
        let saw_ended = events.contains(&BargeInEvent::SpeechEnded);

        // A resumed word invalidates the entire hypothesis. Only reuse a result across
        // consecutive single-frame silence, never across an unexamined multi-frame chunk.
        if saw_onset
            || pcm_16khz_frame.len() != VAD_FRAME_BYTES
            || (!saw_ended
                && !self
                    .vad
                    .ready_for_early_decode(self.config.min_utterance_speech_frames))
        {
            if let Some(task) = self.early.take() {
                task.abort();
            }
        }

        if saw_onset {
            self.pending_utterance_finish = false;
            let interrupted = self.agent_speaking && !self.opening_greeting_pending;
            if interrupted {
                self.abort_outbound_playback()?;
                self.barge_in_count += 1;
            }
            self.flush_pre_roll_into_utterance();
            self.append_utterance(pcm_16khz_frame);

            if interrupted {
                if saw_ended && !self.vad.is_speaking() {
                    self.pending_utterance_finish = true;
                }
                Ok(FrameAction::Event(CallLoopEvent::BargeInInterrupted))
            } else if saw_ended && !self.vad.is_speaking() {
                // Single oversized chunk contained both speech onset and full hangover silence.
                Ok(FrameAction::Transcribe)
            } else {
                Ok(FrameAction::Event(CallLoopEvent::SpeechStarted))
            }
        } else if saw_ended {
            self.pending_utterance_finish = false;
            self.append_utterance(pcm_16khz_frame);
            Ok(FrameAction::Transcribe)
        } else if self.vad.is_speaking() {
            self.append_utterance(pcm_16khz_frame);
            if self.early.is_none()
                && self.transcriber.early_decode()
                && self
                    .vad
                    .ready_for_early_decode(self.config.min_utterance_speech_frames)
            {
                let recognizer = self.transcriber.clone();
                let audio = self.utterance_pcm.clone();
                self.early = Some(tokio::spawn(async move {
                    recognizer.transcribe_16khz_pcm(&audio).await
                }));
            }
            Ok(FrameAction::Event(CallLoopEvent::Listening))
        } else if self.pending_utterance_finish {
            self.pending_utterance_finish = false;
            Ok(FrameAction::Transcribe)
        } else {
            self.push_pre_roll(pcm_16khz_frame);
            Ok(FrameAction::Event(CallLoopEvent::Silent))
        }
    }

    fn end_call_for_max_duration(&mut self) -> Result<(), DaemonError> {
        self.ended = true;
        self.pending_utterance_finish = false;
        self.abort_outbound_playback()?;
        self.utterance_pcm.clear();
        self.pre_roll.clear();
        self.vad.reset();
        Ok(())
    }

    /// The duplex driver must never wait for inference on its capture thread.
    /// Keep a single short preview in flight. The endpoint always uses the complete turn.
    pub async fn advance_caller_caption(&mut self) {
        if !self.transcriber.early_decode() || self.transcript_observer.is_none() {
            return;
        }
        if let Some(task) = self.partial.as_ref() {
            if !task.is_finished() {
                return;
            }
            match self.partial.take().expect("checked above").await {
                Ok(Ok(text)) => self.show_partial(&text, self.last_partial_bytes),
                Ok(Err(error)) => tracing::warn!(%error, "could not recognize a partial caption"),
                Err(error) => tracing::warn!(%error, "partial caption task stopped"),
            }
        }
        let total = self.utterance_pcm.len();
        if self.vad.voiced_frame()
            && total.saturating_sub(self.last_partial_bytes) >= 2 * MIN_PARTIAL_DELTA_BYTES
        {
            self.last_partial_bytes = total;
            let start = total.saturating_sub(4 * MIN_PARTIAL_DELTA_BYTES);
            let audio = self.utterance_pcm[start..].to_vec();
            let recognizer = self.transcriber.clone();
            self.partial = Some(tokio::spawn(async move {
                recognizer.transcribe_16khz_pcm(&audio).await
            }));
        }
    }

    async fn maybe_emit_streaming_partial(&mut self) -> Result<(), DaemonError> {
        if !self.config.streaming_partials || self.transcript_observer.is_none() {
            return Ok(());
        }
        let total_bytes = self.utterance_pcm.len();
        if total_bytes.saturating_sub(self.last_partial_bytes) < MIN_PARTIAL_DELTA_BYTES {
            return Ok(());
        }
        self.last_partial_bytes = total_bytes;
        let window_start = total_bytes.saturating_sub(PARTIAL_WINDOW_BYTES) & !1;
        let window = &self.utterance_pcm[window_start..];
        let raw = self.transcriber.transcribe_16khz_pcm(window).await?;
        self.show_partial(&raw, total_bytes);
        Ok(())
    }

    fn show_partial(&mut self, raw: &str, total_bytes: usize) {
        let text = spoken_text(raw);
        if !text.chars().any(char::is_alphanumeric) {
            return;
        }
        let hypothesis = self.partial_tracker.record(
            &self.config.modem_id,
            &self.config.call_id,
            self.utterance_generation,
            total_bytes as u64,
            &text,
            self.config.voice.language.as_str(),
        );
        self.emit_transcript(
            CallTranscriptSpeaker::Caller,
            &hypothesis.text,
            &hypothesis.stable_prefix,
            false,
        );
    }

    fn emit_transcript(
        &mut self,
        speaker: CallTranscriptSpeaker,
        text: &str,
        stable_prefix: &str,
        is_final: bool,
    ) {
        let Some(observer) = self.transcript_observer.as_ref() else {
            return;
        };
        let sequence = self.next_transcript_seq;
        self.next_transcript_seq = self.next_transcript_seq.wrapping_add(1);
        observer.on_transcript(CallTranscriptEvent {
            call_id: self.config.call_id.clone(),
            sequence,
            speaker,
            text: text.to_string(),
            stable_prefix: stable_prefix.to_string(),
            is_final,
        });
    }

    pub fn take_transcription(&mut self) -> CallFuture<'static, String> {
        self.pending_utterance_finish = false;
        let utterance = std::mem::take(&mut self.utterance_pcm);
        let early = self.early.take();
        if let Some(task) = self.partial.take() {
            task.abort();
        }
        self.pre_roll.clear();
        self.last_partial_bytes = 0;
        self.utterance_generation = self.utterance_generation.wrapping_add(1);
        self.debug_utterance_index = self.debug_utterance_index.saturating_add(1);

        let vad_stats = self.vad.last_utterance_stats();
        let config = self.config.clone();
        let index = self.debug_utterance_index;
        let transcriber = self.transcriber.clone();
        Box::pin(async move {
            let duration_ms =
                ((utterance.len() / 2) as u64 * 1000) / u64::from(DEFAULT_CALL_SAMPLE_RATE_HZ);
            let dropped_short = config.min_utterance_speech_frames > 0
                && vad_stats
                    .is_some_and(|stats| stats.speech_frames < config.min_utterance_speech_frames);

            if dropped_short {
                if config.audio_debug.enabled {
                    let rms_dbfs = pcm16_rms_dbfs(&utterance);
                    let peak_dbfs = pcm16_peak_dbfs(&utterance);
                    crate::logging::info_with_fields(
                        "calls.audio.debug",
                        "dropped short caller utterance before STT",
                        serde_json::json!({
                            "call_id": config.call_id,
                            "utterance": index,
                            "duration_ms": duration_ms,
                            "rms_dbfs": (rms_dbfs * 10.0).round() / 10.0,
                            "peak_dbfs": (peak_dbfs * 10.0).round() / 10.0,
                            "speech_frames": vad_stats.map(|s| s.speech_frames),
                            "total_frames": vad_stats.map(|s| s.total_frames),
                            "noise_floor_dbfs": vad_stats.map(|s| (s.noise_floor_dbfs * 10.0).round() / 10.0),
                            "threshold_dbfs": vad_stats.map(|s| (s.threshold_dbfs * 10.0).round() / 10.0),
                            "dropped_short": true,
                        }),
                    );
                }
                return Ok(String::new());
            }

            let started_stt = std::time::Instant::now();
            let raw_transcript = match early {
                Some(task) => task.await.map_err(|e| {
                    super::refuse(
                        "calls_stt_failed",
                        format!("Speech recognition stopped: {e}"),
                        true,
                    )
                })??,
                None => transcriber.transcribe_16khz_pcm(&utterance).await?,
            };
            let stt_ms = started_stt.elapsed().as_millis() as u64;
            let caller_transcript = spoken_text(&raw_transcript);

            if config.audio_debug.enabled {
                let rms_dbfs = pcm16_rms_dbfs(&utterance);
                let peak_dbfs = pcm16_peak_dbfs(&utterance);
                if let Some(dump_dir) = config.audio_debug.dump_dir.as_deref() {
                    write_debug_utterance_wav(dump_dir, &config.call_id, index, &utterance);
                }
                crate::logging::info_with_fields(
                    "calls.audio.debug",
                    "transcribed caller utterance",
                    serde_json::json!({
                        "call_id": config.call_id,
                        "utterance": index,
                        "duration_ms": duration_ms,
                        "stt_ms": stt_ms,
                        "rms_dbfs": (rms_dbfs * 10.0).round() / 10.0,
                        "peak_dbfs": (peak_dbfs * 10.0).round() / 10.0,
                        "speech_frames": vad_stats.map(|s| s.speech_frames),
                        "total_frames": vad_stats.map(|s| s.total_frames),
                        "noise_floor_dbfs": vad_stats.map(|s| (s.noise_floor_dbfs * 10.0).round() / 10.0),
                        "threshold_dbfs": vad_stats.map(|s| (s.threshold_dbfs * 10.0).round() / 10.0),
                        "dropped_short": false,
                        "text": caller_transcript,
                    }),
                );
            }

            Ok(caller_transcript)
        })
    }

    pub async fn deliver_transcript(
        &mut self,
        caller_transcript: String,
    ) -> Result<CallLoopEvent, DaemonError> {
        if !caller_transcript.chars().any(char::is_alphanumeric) {
            return Ok(CallLoopEvent::EmptyTranscript);
        }
        self.emit_transcript(
            CallTranscriptSpeaker::Caller,
            &caller_transcript,
            &caller_transcript,
            true,
        );

        let turn = CallAgentTurn {
            call_id: self.config.call_id.clone(),
            modem_id: self.config.modem_id.clone(),
            caller_number: self.config.caller_number.clone(),
            direction: self.config.direction,
            caller_transcript: caller_transcript.clone(),
        };
        let raw_reply = match self.responder.reply(turn).await {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(fallback) = self.config.offline_fallback_reply.as_ref() {
                    fallback.clone()
                } else {
                    return Err(error);
                }
            }
        };
        // The Phone Room agent queues speech separately. A delivered message
        // alone must neither acknowledge it nor cut off queued speech.
        if raw_reply.is_empty() {
            return Ok(CallLoopEvent::TurnCompleted {
                caller_transcript,
                spoken_reply: String::new(),
                outbound_pcm_bytes: 0,
                barge_in_count: self.barge_in_count,
            });
        }
        let prepared = self.start_reply_playback(&raw_reply).await?;

        Ok(CallLoopEvent::TurnCompleted {
            caller_transcript,
            spoken_reply: prepared.spoken_reply,
            outbound_pcm_bytes: prepared.outbound_pcm_bytes,
            barge_in_count: self.barge_in_count,
        })
    }

    async fn synthesize_16khz(&self, spoken_text: &str) -> Result<Vec<u8>, DaemonError> {
        let engine = Arc::clone(&self.tts_engine);
        let voice_dir = self.config.voice_dir.clone();
        let voice = self.config.voice.clone();
        let text = spoken_text.to_string();

        let synthesized =
            tokio::task::spawn_blocking(move || engine.synthesize(&voice_dir, &voice, &text))
                .await
                .map_err(|error| {
                    super::refuse(
                        "calls_tts_failed",
                        format!("Call voice synthesis task stopped unexpectedly: {error}."),
                        true,
                    )
                })??;

        Ok(resample_pcm16_linear(
            &synthesized.pcm,
            synthesized.sample_rate_hz,
            DEFAULT_CALL_SAMPLE_RATE_HZ,
        ))
    }

    pub fn call_id(&self) -> &str {
        &self.config.call_id
    }

    pub fn sink_underrun_count(&self) -> u64 {
        self.sink.underrun_count()
    }

    pub fn sink_spawn_count(&self) -> u64 {
        self.sink.spawn_count()
    }

    pub fn sink_arc(&self) -> Arc<dyn CallAudioSink> {
        Arc::clone(&self.sink)
    }

    pub fn has_outbound_pcm(&self) -> bool {
        self.outbound_offset < self.outbound_pcm.len()
    }

    pub fn pop_next_pending_sentence(&mut self) -> Option<String> {
        self.pending_outbound_sentences.pop_front()
    }

    pub fn requeue_pending_sentence_front(&mut self, sentence: String) {
        self.pending_outbound_sentences.push_front(sentence);
    }

    pub fn clear_pending_sentences(&mut self) {
        self.pending_outbound_sentences.clear();
    }

    pub fn update_speaking(&mut self, synthesizing: bool) {
        // A caller can interrupt even in the gap between two sentences.
        self.agent_speaking =
            synthesizing || self.has_outbound_pcm() || !self.pending_outbound_sentences.is_empty();
        if !self.agent_speaking {
            self.opening_greeting_pending = false;
        }
    }

    pub fn mark_opening_greeting_pending(&mut self) {
        self.opening_greeting_pending = true;
    }

    pub fn clear_opening_greeting_pending(&mut self) {
        self.opening_greeting_pending = false;
    }

    pub fn caller_speaking(&self) -> bool {
        self.vad.is_speaking() || self.pending_utterance_finish
    }

    /// Splits a raw greeting or reply into spoken sentences, records the agent transcript, and
    /// queues trailing sentences, returning the first sentence for asynchronous synthesis.
    pub fn prepare_greeting_sentences(&mut self, raw_reply: &str) -> Option<String> {
        if self.ended {
            return None;
        }
        let spoken = prepare_spoken_text(raw_reply, self.config.max_spoken_chars);
        if spoken.text.is_empty() {
            return None;
        }
        let mut iter = split_spoken_sentences(&spoken.text).into_iter();
        let first = iter.next()?;
        self.pending_outbound_sentences = iter.collect();
        self.agent_speaking = true;
        self.emit_transcript(
            CallTranscriptSpeaker::Agent,
            &spoken.text,
            &spoken.text,
            true,
        );
        Some(first)
    }

    pub fn spawn_synthesize_sentence(
        &self,
        sentence: String,
    ) -> tokio::task::JoinHandle<Result<Vec<u8>, DaemonError>> {
        let engine = Arc::clone(&self.tts_engine);
        let voice_dir = self.config.voice_dir.clone();
        let voice = self.config.voice.clone();
        tokio::spawn(async move {
            let synthesized = tokio::task::spawn_blocking(move || {
                engine.synthesize(&voice_dir, &voice, &sentence)
            })
            .await
            .map_err(|error| {
                super::refuse(
                    "calls_tts_failed",
                    format!("Call voice synthesis task stopped unexpectedly: {error}."),
                    true,
                )
            })??;
            Ok(resample_pcm16_linear(
                &synthesized.pcm,
                synthesized.sample_rate_hz,
                DEFAULT_CALL_SAMPLE_RATE_HZ,
            ))
        })
    }

    pub fn abort_outbound_playback(&mut self) -> Result<(), DaemonError> {
        self.outbound_pcm.clear();
        self.outbound_offset = 0;
        self.pending_outbound_sentences.clear();
        self.agent_speaking = false;
        self.turn_playback_active = false;
        self.opening_greeting_pending = false;
        self.sink.stop_playback()
    }

    fn push_pre_roll(&mut self, pcm: &[u8]) {
        let aligned_len = pcm.len() & !1;
        if aligned_len == 0 {
            return;
        }
        let slice = &pcm[..aligned_len];
        if slice.len() >= PRE_ROLL_BYTES {
            self.pre_roll.clear();
            let start = (slice.len() - PRE_ROLL_BYTES) & !1;
            self.pre_roll.extend_from_slice(&slice[start..]);
            return;
        }
        self.pre_roll.extend_from_slice(slice);
        if self.pre_roll.len() > PRE_ROLL_BYTES {
            let excess = (self.pre_roll.len() - PRE_ROLL_BYTES + 1) & !1;
            self.pre_roll.drain(..excess.min(self.pre_roll.len()));
        }
    }

    fn flush_pre_roll_into_utterance(&mut self) {
        if self.pre_roll.is_empty() {
            return;
        }
        let pre = std::mem::take(&mut self.pre_roll);
        self.append_utterance(&pre);
    }

    fn append_utterance(&mut self, pcm: &[u8]) {
        let max_bytes = self.config.max_utterance_bytes & !1;
        let remaining = max_bytes.saturating_sub(self.utterance_pcm.len());
        let to_copy = (pcm.len() & !1).min(remaining);
        if to_copy > 0 {
            self.utterance_pcm.extend_from_slice(&pcm[..to_copy]);
        }
    }
}

pub enum FrameAction {
    Event(CallLoopEvent),
    Transcribe,
}

/// Summary returned when [`run_call_voice_duplex`] finishes or is cancelled cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplexCallRunSummary {
    pub frames_processed: usize,
    pub turns_completed: usize,
    pub barge_in_count: usize,
    pub outbound_bytes_written: usize,
    pub ended_by_max_duration: bool,
    pub cancelled: bool,
}

/// Drives a full-duplex cellular call voice loop from a [`CallAudioCapture`] stream through
/// [`CallAgentSession`] (VAD, barge-in, streaming recognition, responder, sentence-chunked Piper)
/// and out to the session's [`CallAudioSink`], tearing down both capture and playback cleanly.
/// What a call loop asks of the conversation it runs for: words to say that no caller turn produced (an agent's
/// `speak`), and the loop's events (barge-in, turns).
pub trait DuplexConversation: Send {
    /// Words to start now; `caller_speaking` is the voice detector's view, so words can wait for the caller's pause.
    fn next_speech(&mut self, caller_speaking: bool) -> Option<String>;
    /// After each caller frame: what it led to, and whether the agent's voice is still playing.
    fn on_event(&mut self, event: &CallLoopEvent, agent_speaking: bool);
    /// The caller's side of the line, 20 ms at a time, and whether it carried speech.
    fn on_caller_sound(&mut self, _frame: &[u8], _voiced: bool) {}
    /// A step of a reply's response time, as the loop reaches it (row 1334).
    fn on_stage(&mut self, _stage: LoopStage) {}
    /// One sentence of the agent's reply could not be synthesized (timed out, exceeded max audio
    /// length, or produced empty audio) and was skipped while keeping the call open.
    fn on_sentence_not_said(&mut self, _sentence: &str, _reason: &str) {}
    /// Optional wakeup signaled when new agent speech is queued so the cascade loop starts TTS
    /// immediately instead of waiting for the next 20 ms playback tick (row 1245).
    fn speech_notify(&self) -> Option<Arc<tokio::sync::Notify>> {
        None
    }
}

/// The steps between the caller's words and the agent's reply on the line that the cascade loop sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopStage {
    /// One caller frame, and whether it carried speech.
    CallerFrame { voiced: bool },
    /// The voice detector ended the caller's turn.
    Endpoint,
    /// Speech recognition returned the caller's words.
    Recognized,
    /// The reply's first synthesized audio is ready.
    SynthFirstAudio,
    /// A frame of the reply went to the line.
    AudioOut,
    /// The reply finished playing.
    ReplyFinished,
}

/// A loop whose replies come only from its responder.
pub struct ResponderOnly;

impl DuplexConversation for ResponderOnly {
    fn next_speech(&mut self, _caller_speaking: bool) -> Option<String> {
        None
    }
    fn on_event(&mut self, _event: &CallLoopEvent, _agent_speaking: bool) {}
}

pub async fn run_call_voice_duplex(
    session: &mut CallAgentSession,
    capture: &mut dyn CallAudioCapture,
    cancel: &AtomicBool,
    initial_greeting: Option<&str>,
    conversation: &mut dyn DuplexConversation,
) -> Result<DuplexCallRunSummary, DaemonError> {
    let mut summary = DuplexCallRunSummary {
        frames_processed: 0,
        turns_completed: 0,
        barge_in_count: 0,
        outbound_bytes_written: 0,
        ended_by_max_duration: false,
        cancelled: false,
    };

    let result: Result<(), DaemonError> = async {
        if let Some(greeting) = initial_greeting {
            if !greeting.trim().is_empty() {
                session.start_reply_playback(greeting).await?;
            }
        }

        let mut frame_buf = vec![0u8; VAD_FRAME_BYTES];
        loop {
            if cancel.load(Ordering::Acquire) {
                summary.cancelled = true;
                break;
            }
            let read = capture.read_16khz_frame(&mut frame_buf)?;
            if read == 0 {
                break;
            }
            summary.frames_processed += 1;
            let elapsed_secs = (summary.frames_processed as u64 * 20) / 1000;
            // What is playing plays to its end (the disclosure first of all); a caller who talks over it stops it.
            if !session.is_agent_speaking() {
                if let Some(speech) = conversation.next_speech(session.caller_speaking()) {
                    session.start_reply_playback(&speech).await?;
                }
            }

            if let OutboundFrameResult::FrameWritten { bytes_written, .. } =
                session.step_outbound_streaming().await?
            {
                summary.outbound_bytes_written += bytes_written;
            }

            let event = session
                .feed_caller_frame(&frame_buf[..read], elapsed_secs)
                .await?;
            conversation.on_event(&event, session.is_agent_speaking());
            match event {
                CallLoopEvent::TurnCompleted { .. } => {
                    summary.turns_completed += 1;
                }
                CallLoopEvent::MaxDurationReached => {
                    summary.ended_by_max_duration = true;
                    break;
                }
                _ => {}
            }
        }

        // Drain any remaining queued reply frames only when the call ended cleanly on input EOF
        // (not when cancelled for hang-up / take-over or when max duration stopped the call).
        if !summary.cancelled && !summary.ended_by_max_duration {
            while let OutboundFrameResult::FrameWritten { bytes_written, .. } =
                session.step_outbound_streaming().await?
            {
                summary.outbound_bytes_written += bytes_written;
            }
        }
        Ok(())
    }
    .await;
    let _ = session.abort_outbound_playback();
    let _ = capture.stop_capture();
    result?;
    summary.barge_in_count = session.barge_in_count();
    Ok(summary)
}
