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
use super::modem::CallDirection;
use super::policy::DEFAULT_MAX_CALL_DURATION_SECS;
use crate::dictation::streaming::{
    BargeInDetector, BargeInEvent, StreamingPartialTracker, MIN_PARTIAL_DELTA_BYTES,
    PARTIAL_WINDOW_BYTES, VAD_FRAME_BYTES,
};
use crate::dictation::{pcm16_to_f32, spoken_text, ModelSpec, SpeechEngine, WhisperEngine};
use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::TtsEngine;
use crate::voice::spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};

/// Maximum caller utterance buffered per turn (30 s at 16 kHz mono s16le PCM).
pub const MAX_CALLER_UTTERANCE_BYTES: usize = DEFAULT_CALL_SAMPLE_RATE_HZ as usize * 2 * 30;

/// Default outbound playback chunk size (20 ms at 16 kHz mono s16le PCM = 640 bytes).
pub const DEFAULT_OUTBOUND_FRAME_BYTES: usize = VAD_FRAME_BYTES;

/// Rolling pre-roll retained before VAD onset (160 ms = 8 frames) so leading phonemes are preserved.
const PRE_ROLL_BYTES: usize = VAD_FRAME_BYTES * 8;

/// Leading/trailing silence padding (250 ms at 16 kHz) added before Whisper inference so
/// VAD-trimmed utterances keep clean acoustic boundaries.
const WHISPER_PAD_SAMPLES: usize = DEFAULT_CALL_SAMPLE_RATE_HZ as usize / 4;

pub type CallFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send + 'a>>;

/// Transcribes a caller utterance captured at 16 kHz mono signed 16-bit little-endian PCM.
pub trait CallTranscriber: Send + Sync {
    fn transcribe_16khz_pcm<'a>(&'a self, pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String>;
}

/// Local whisper.cpp caller transcriber reusing the kernel's [`WhisperEngine`].
pub struct LocalWhisperCallTranscriber {
    model_path: PathBuf,
    language: Option<String>,
    engine: Arc<dyn SpeechEngine>,
}

impl LocalWhisperCallTranscriber {
    pub fn new(model_path: PathBuf) -> Self {
        Self {
            model_path,
            language: None,
            engine: Arc::new(WhisperEngine::default()),
        }
    }

    pub fn from_dictation_dir(dir: &Path) -> Self {
        Self::new(ModelSpec::pinned().path(dir))
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn release(&self) {
        self.engine.release();
    }
}

impl CallTranscriber for LocalWhisperCallTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        let model_path = self.model_path.clone();
        let language = self.language.clone();
        let engine = Arc::clone(&self.engine);
        let pcm = pcm_16khz_s16le.to_vec();

        Box::pin(async move {
            if pcm.len() < 2 {
                return Ok(String::new());
            }
            let transcription = tokio::task::spawn_blocking(move || {
                if !model_path.is_file() {
                    return Err(super::refuse(
                        "calls_stt_model_missing",
                        format!(
                            "Local speech model not found at {}. Download the dictation model and try again.",
                            model_path.display()
                        ),
                        false,
                    ));
                }
                let speech = pcm16_to_f32(&pcm);
                let mut padded = Vec::with_capacity(speech.len() + WHISPER_PAD_SAMPLES * 2);
                padded.resize(WHISPER_PAD_SAMPLES, 0.0);
                padded.extend_from_slice(&speech);
                padded.resize(padded.len() + WHISPER_PAD_SAMPLES, 0.0);

                engine
                    .transcribe(&model_path, &padded, language.as_deref())
                    .map_err(|error| {
                        super::refuse(
                            "calls_stt_failed",
                            format!("Call speech transcription failed: {error}."),
                            true,
                        )
                    })
            })
            .await
            .map_err(|error| {
                super::refuse(
                    "calls_stt_failed",
                    format!("Call speech transcription task stopped unexpectedly: {error}."),
                    true,
                )
            })??;

            Ok(spoken_text(&transcription.text))
        })
    }
}

/// Caller utterance context handed to the Chariox agent prompt bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAgentTurn {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: CallDirection,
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

/// Resamples mono signed 16-bit little-endian PCM from `from_hz` to `to_hz` using linear
/// interpolation. Odd trailing bytes are ignored safely.
pub fn resample_pcm16_linear(pcm: &[u8], from_hz: u32, to_hz: u32) -> Vec<u8> {
    if from_hz == 0 || to_hz == 0 {
        return Vec::new();
    }
    let pairs = pcm.as_chunks::<2>().0;
    if pairs.is_empty() {
        return Vec::new();
    }
    if from_hz == to_hz {
        return pcm[..pairs.len() * 2].to_vec();
    }

    let samples: Vec<f32> = pairs
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)))
        .collect();
    let ratio = f64::from(from_hz) / f64::from(to_hz);
    let out_len = ((samples.len() as f64 * f64::from(to_hz)) / f64::from(from_hz)).round() as usize;
    if out_len == 0 {
        return Vec::new();
    }

    let last = samples.len() - 1;
    let mut out = Vec::with_capacity(out_len * 2);
    for idx_out in 0..out_len {
        let src = (idx_out as f64) * ratio;
        let idx = (src.floor() as usize).min(last);
        let next = (idx + 1).min(last);
        let frac = (src - idx as f64) as f32;
        let interp = (samples[idx] + (samples[next] - samples[idx]) * frac)
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        out.extend_from_slice(&interp.to_le_bytes());
    }
    out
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

/// Configuration for a [`CallAgentSession`].
#[derive(Debug, Clone)]
pub struct CallAgentConfig {
    pub call_id: String,
    pub modem_id: String,
    pub caller_number: String,
    pub direction: CallDirection,
    pub max_call_duration_secs: u32,
    pub voice_dir: PathBuf,
    pub voice: VoiceSpec,
    pub max_spoken_chars: usize,
    pub max_utterance_bytes: usize,
    pub outbound_chunk_bytes: usize,
    /// When `true`, runs partial Whisper passes every [`MIN_PARTIAL_DELTA_BYTES`] while the
    /// caller speaks and emits live updates to any attached [`CallTranscriptObserver`].
    pub streaming_partials: bool,
    /// Optional plain spoken fallback when the agent responder fails with a retryable error
    /// (such as no mobile data during a 2G cellular call).
    pub offline_fallback_reply: Option<String>,
}

impl CallAgentConfig {
    pub fn new(
        call_id: impl Into<String>,
        modem_id: impl Into<String>,
        caller_number: impl Into<String>,
        direction: CallDirection,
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
            streaming_partials: false,
            offline_fallback_reply: None,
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
    barge_in_count: usize,
    pending_utterance_finish: bool,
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
            vad: BargeInDetector::new(),
            pre_roll: Vec::with_capacity(PRE_ROLL_BYTES),
            utterance_pcm: Vec::new(),
            outbound_pcm: Vec::new(),
            outbound_offset: 0,
            pending_outbound_sentences: VecDeque::new(),
            agent_speaking: false,
            barge_in_count: 0,
            pending_utterance_finish: false,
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
        if self.ended {
            self.abort_outbound_playback()?;
            return Ok(OutboundFrameResult::Idle);
        }
        if !self.agent_speaking || self.outbound_offset >= self.outbound_pcm.len() {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.agent_speaking = !self.pending_outbound_sentences.is_empty();
            return Ok(OutboundFrameResult::Idle);
        }

        let chunk_size = self.config.outbound_chunk_bytes.max(2) & !1;
        let end = (self.outbound_offset + chunk_size).min(self.outbound_pcm.len());
        let bytes_written = {
            let chunk = &self.outbound_pcm[self.outbound_offset..end];
            self.sink.write_16khz_pcm(chunk)?;
            chunk.len()
        };
        self.outbound_offset = end;

        let remaining_bytes = self.outbound_pcm.len().saturating_sub(self.outbound_offset);
        if remaining_bytes == 0 {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.agent_speaking = !self.pending_outbound_sentences.is_empty();
        }

        Ok(OutboundFrameResult::FrameWritten {
            bytes_written,
            remaining_bytes,
        })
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
        if self.ended || elapsed_secs >= u64::from(self.config.max_call_duration_secs) {
            self.end_call_for_max_duration()?;
            return Ok(CallLoopEvent::MaxDurationReached);
        }

        // Use feed_pcm_events so oversized chunks containing both onset and hangover silence
        // never leave a stale deferred SpeechEnded behind in BargeInDetector.
        let events = self.vad.feed_pcm_events(pcm_16khz_frame);
        let saw_onset = events.contains(&BargeInEvent::SpeechOnset);
        let saw_ended = events.contains(&BargeInEvent::SpeechEnded);

        if saw_onset {
            self.pending_utterance_finish = false;
            let interrupted = self.agent_speaking;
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
                Ok(CallLoopEvent::BargeInInterrupted)
            } else if saw_ended && !self.vad.is_speaking() {
                // Single oversized chunk contained both speech onset and full hangover silence.
                self.finish_utterance().await
            } else {
                Ok(CallLoopEvent::SpeechStarted)
            }
        } else if saw_ended {
            self.pending_utterance_finish = false;
            self.append_utterance(pcm_16khz_frame);
            self.finish_utterance().await
        } else if self.vad.is_speaking() {
            self.append_utterance(pcm_16khz_frame);
            self.maybe_emit_streaming_partial().await?;
            Ok(CallLoopEvent::Listening)
        } else if self.pending_utterance_finish {
            self.pending_utterance_finish = false;
            self.finish_utterance().await
        } else {
            self.push_pre_roll(pcm_16khz_frame);
            Ok(CallLoopEvent::Silent)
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
        let text = raw.trim();
        if text.is_empty() {
            return Ok(());
        }
        let hypothesis = self.partial_tracker.record(
            &self.config.modem_id,
            &self.config.call_id,
            self.utterance_generation,
            total_bytes as u64,
            text,
            self.config.voice.language.as_str(),
        );
        self.emit_transcript(
            CallTranscriptSpeaker::Caller,
            &hypothesis.text,
            &hypothesis.stable_prefix,
            false,
        );
        Ok(())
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

    async fn finish_utterance(&mut self) -> Result<CallLoopEvent, DaemonError> {
        self.pending_utterance_finish = false;
        let utterance = std::mem::take(&mut self.utterance_pcm);
        self.pre_roll.clear();
        self.last_partial_bytes = 0;
        self.utterance_generation = self.utterance_generation.wrapping_add(1);

        let raw_transcript = self.transcriber.transcribe_16khz_pcm(&utterance).await?;
        let caller_transcript = raw_transcript.trim().to_string();
        if caller_transcript.is_empty() {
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

    /// Aborts any active or queued outbound TTS playback immediately.
    pub fn abort_outbound(&mut self) -> Result<(), DaemonError> {
        self.abort_outbound_playback()
    }

    pub(crate) fn has_outbound_pcm(&self) -> bool {
        self.outbound_offset < self.outbound_pcm.len()
    }

    pub(crate) fn pop_next_pending_sentence(&mut self) -> Option<String> {
        self.pending_outbound_sentences.pop_front()
    }

    pub(crate) fn finish_outbound_idle_if_empty(&mut self, tts_in_flight: bool) {
        if self.outbound_offset >= self.outbound_pcm.len()
            && self.pending_outbound_sentences.is_empty()
            && !tts_in_flight
        {
            self.outbound_pcm.clear();
            self.outbound_offset = 0;
            self.agent_speaking = false;
        }
    }

    /// Appends newly synthesized 16 kHz mono s16le PCM to the outbound playback buffer without
    /// discarding unread audio already queued for playback.
    pub(crate) fn append_synthesized_pcm(&mut self, mut pcm_16khz_s16le: Vec<u8>) {
        if self.ended {
            return;
        }
        if !pcm_16khz_s16le.len().is_multiple_of(2) {
            pcm_16khz_s16le.pop();
        }
        if pcm_16khz_s16le.is_empty() {
            return;
        }
        if self.outbound_offset >= self.outbound_pcm.len() {
            self.outbound_pcm = pcm_16khz_s16le;
            self.outbound_offset = 0;
        } else {
            if self.outbound_offset > 0 {
                self.outbound_pcm.drain(..self.outbound_offset);
                self.outbound_offset = 0;
            }
            self.outbound_pcm.extend_from_slice(&pcm_16khz_s16le);
        }
        self.agent_speaking = true;
    }

    /// Splits a raw greeting or reply into spoken sentences, records the agent transcript, and
    /// queues trailing sentences, returning the first sentence for asynchronous synthesis.
    pub(crate) fn prepare_greeting_sentences(&mut self, raw_reply: &str) -> Option<String> {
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

    /// Fast synchronous VAD + barge-in pass used by the concurrent duplex driver so capture and
    /// playback never stall while Whisper or Piper inference runs in the background.
    pub(crate) fn ingest_caller_frame_nonblocking(
        &mut self,
        pcm_16khz_frame: &[u8],
        elapsed_secs: u64,
        inference_active: bool,
    ) -> Result<NonBlockingFrameAction, DaemonError> {
        if self.ended || elapsed_secs >= u64::from(self.config.max_call_duration_secs) {
            self.end_call_for_max_duration()?;
            return Ok(NonBlockingFrameAction::MaxDurationReached);
        }

        let events = self.vad.feed_pcm_events(pcm_16khz_frame);
        let saw_onset = events.contains(&BargeInEvent::SpeechOnset);
        let saw_ended = events.contains(&BargeInEvent::SpeechEnded);

        if saw_onset {
            self.pending_utterance_finish = false;
            let interrupted = self.agent_speaking || inference_active;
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
                Ok(NonBlockingFrameAction::BargeInInterrupted)
            } else if saw_ended && !self.vad.is_speaking() {
                Ok(self.take_utterance_for_finish())
            } else {
                Ok(NonBlockingFrameAction::Continue)
            }
        } else if saw_ended {
            self.pending_utterance_finish = false;
            self.append_utterance(pcm_16khz_frame);
            Ok(self.take_utterance_for_finish())
        } else if self.vad.is_speaking() {
            self.append_utterance(pcm_16khz_frame);
            if let Some(req) = self.take_partial_window_if_due() {
                Ok(req)
            } else {
                Ok(NonBlockingFrameAction::Continue)
            }
        } else if self.pending_utterance_finish {
            self.pending_utterance_finish = false;
            Ok(self.take_utterance_for_finish())
        } else {
            self.push_pre_roll(pcm_16khz_frame);
            Ok(NonBlockingFrameAction::Continue)
        }
    }

    fn take_partial_window_if_due(&mut self) -> Option<NonBlockingFrameAction> {
        if !self.config.streaming_partials || self.transcript_observer.is_none() {
            return None;
        }
        let total_bytes = self.utterance_pcm.len();
        if total_bytes.saturating_sub(self.last_partial_bytes) < MIN_PARTIAL_DELTA_BYTES {
            return None;
        }
        self.last_partial_bytes = total_bytes;
        let window_start = total_bytes.saturating_sub(PARTIAL_WINDOW_BYTES) & !1;
        let window = self.utterance_pcm[window_start..].to_vec();
        Some(NonBlockingFrameAction::MaybePartial {
            generation: self.utterance_generation,
            total_bytes,
            window,
        })
    }

    fn take_utterance_for_finish(&mut self) -> NonBlockingFrameAction {
        self.pending_utterance_finish = false;
        let utterance = std::mem::take(&mut self.utterance_pcm);
        self.pre_roll.clear();
        self.last_partial_bytes = 0;
        self.utterance_generation = self.utterance_generation.wrapping_add(1);
        NonBlockingFrameAction::FinishUtterance { utterance }
    }

    pub(crate) fn record_partial_transcript(
        &mut self,
        generation: u64,
        total_bytes: usize,
        raw_text: &str,
    ) {
        if generation != self.utterance_generation || !self.vad.is_speaking() {
            return;
        }
        let text = raw_text.trim();
        if text.is_empty() {
            return;
        }
        let hypothesis = self.partial_tracker.record(
            &self.config.modem_id,
            &self.config.call_id,
            generation,
            total_bytes as u64,
            text,
            self.config.voice.language.as_str(),
        );
        self.emit_transcript(
            CallTranscriptSpeaker::Caller,
            &hypothesis.text,
            &hypothesis.stable_prefix,
            false,
        );
    }

    pub(crate) fn spawn_transcribe(
        &self,
        pcm: Vec<u8>,
    ) -> tokio::task::JoinHandle<Result<String, DaemonError>> {
        let transcriber = Arc::clone(&self.transcriber);
        tokio::spawn(async move { transcriber.transcribe_16khz_pcm(&pcm).await })
    }

    pub(crate) fn spawn_synthesize_sentence(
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

    pub(crate) fn spawn_turn_inference(
        &self,
        utterance: Vec<u8>,
    ) -> tokio::task::JoinHandle<Result<Option<CompletedTurnInference>, DaemonError>> {
        let transcriber = Arc::clone(&self.transcriber);
        let responder = Arc::clone(&self.responder);
        let engine = Arc::clone(&self.tts_engine);
        let config = self.config.clone();
        tokio::spawn(async move {
            let raw_transcript = transcriber.transcribe_16khz_pcm(&utterance).await?;
            let caller_transcript = raw_transcript.trim().to_string();
            if caller_transcript.is_empty() {
                return Ok(None);
            }
            let turn = CallAgentTurn {
                call_id: config.call_id.clone(),
                modem_id: config.modem_id.clone(),
                caller_number: config.caller_number.clone(),
                direction: config.direction,
                caller_transcript: caller_transcript.clone(),
            };
            let raw_reply = match responder.reply(turn).await {
                Ok(reply) => reply,
                Err(error) => {
                    if let Some(fallback) = config.offline_fallback_reply.as_ref() {
                        fallback.clone()
                    } else {
                        return Err(error);
                    }
                }
            };
            let spoken = prepare_spoken_text(&raw_reply, config.max_spoken_chars);
            if spoken.text.is_empty() {
                return Ok(Some(CompletedTurnInference {
                    caller_transcript,
                    spoken_reply: String::new(),
                    first_sentence_pcm: Vec::new(),
                    remaining_sentences: Vec::new(),
                }));
            }
            let mut sentences = split_spoken_sentences(&spoken.text).into_iter();
            let Some(first_sentence) = sentences.next() else {
                return Ok(Some(CompletedTurnInference {
                    caller_transcript,
                    spoken_reply: String::new(),
                    first_sentence_pcm: Vec::new(),
                    remaining_sentences: Vec::new(),
                }));
            };
            let remaining_sentences: Vec<String> = sentences.collect();
            let voice_dir = config.voice_dir.clone();
            let voice = config.voice.clone();
            let synthesized = tokio::task::spawn_blocking(move || {
                engine.synthesize(&voice_dir, &voice, &first_sentence)
            })
            .await
            .map_err(|error| {
                super::refuse(
                    "calls_tts_failed",
                    format!("Call voice synthesis task stopped unexpectedly: {error}."),
                    true,
                )
            })??;
            let first_sentence_pcm = resample_pcm16_linear(
                &synthesized.pcm,
                synthesized.sample_rate_hz,
                DEFAULT_CALL_SAMPLE_RATE_HZ,
            );
            Ok(Some(CompletedTurnInference {
                caller_transcript,
                spoken_reply: spoken.text,
                first_sentence_pcm,
                remaining_sentences,
            }))
        })
    }

    pub(crate) fn apply_completed_turn(&mut self, completed: CompletedTurnInference) {
        self.emit_transcript(
            CallTranscriptSpeaker::Caller,
            &completed.caller_transcript,
            &completed.caller_transcript,
            true,
        );
        if completed.spoken_reply.is_empty() {
            return;
        }
        self.pending_outbound_sentences = completed.remaining_sentences.into();
        self.enqueue_outbound_pcm(completed.first_sentence_pcm);
        self.emit_transcript(
            CallTranscriptSpeaker::Agent,
            &completed.spoken_reply,
            &completed.spoken_reply,
            true,
        );
    }

    fn abort_outbound_playback(&mut self) -> Result<(), DaemonError> {
        self.outbound_pcm.clear();
        self.outbound_offset = 0;
        self.pending_outbound_sentences.clear();
        self.agent_speaking = false;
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

pub(crate) enum NonBlockingFrameAction {
    Continue,
    MaxDurationReached,
    BargeInInterrupted,
    MaybePartial {
        generation: u64,
        total_bytes: usize,
        window: Vec<u8>,
    },
    FinishUtterance {
        utterance: Vec<u8>,
    },
}

pub(crate) struct CompletedTurnInference {
    pub caller_transcript: String,
    pub spoken_reply: String,
    pub first_sentence_pcm: Vec<u8>,
    pub remaining_sentences: Vec<String>,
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
/// [`CallAgentSession`] (VAD, barge-in, streaming Whisper, responder, sentence-chunked Piper)
/// and out to the session's [`CallAudioSink`], tearing down both capture and playback
/// unconditionally on success, error, max duration, or cancellation.
pub async fn run_call_voice_duplex(
    session: &mut CallAgentSession,
    capture: &mut dyn CallAudioCapture,
    cancel: &AtomicBool,
    initial_greeting: Option<&str>,
) -> Result<DuplexCallRunSummary, DaemonError> {
    let mut summary = DuplexCallRunSummary {
        frames_processed: 0,
        turns_completed: 0,
        barge_in_count: 0,
        outbound_bytes_written: 0,
        ended_by_max_duration: false,
        cancelled: false,
    };

    let run_result: Result<(), DaemonError> = async {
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

            if let OutboundFrameResult::FrameWritten { bytes_written, .. } =
                session.step_outbound_streaming().await?
            {
                summary.outbound_bytes_written += bytes_written;
            }

            let event = session
                .feed_caller_frame(&frame_buf[..read], elapsed_secs)
                .await?;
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

    // Unconditional teardown: stop playback and capture on success, error, max duration, or cancel.
    let _ = session.abort_outbound_playback();
    let _ = capture.stop_capture();
    summary.barge_in_count = session.barge_in_count();
    run_result?;
    Ok(summary)
}
