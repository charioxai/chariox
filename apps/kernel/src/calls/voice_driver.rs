//! Concurrent live call voice driver and answered-call voice factory.
//!
//! Decouples real-time 20 ms ALSA capture, barge-in detection, and playback replenishment from
//! blocking Whisper and Piper inference so audio never stalls during transcription or synthesis,
//! and guarantees unconditional capture/playback teardown on success, error, hang-up, or take-over.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::{AbortHandle, JoinHandle};

use super::agent_loop::{
    CallAgentConfig, CallAgentResponder, CallAgentSession, CallAgentTurn, CallFuture,
    CallTranscriptObserver, CompletedTurnInference, DuplexCallRunSummary,
    LocalWhisperCallTranscriber, NonBlockingFrameAction, OutboundFrameResult,
    DEFAULT_OFFLINE_FALLBACK_REPLY,
};
use super::alsa_bridge::{AlsaCallBridge, CallAudioCapture};
use super::bridge::BridgeHandle;
use super::modem::CallRecord;
use super::piper_worker::PersistentPiperEngine;
use crate::dictation::streaming::VAD_FRAME_BYTES;
use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;

const CAPTURE_CHANNEL_CAPACITY: usize = 128;
const OUTBOUND_TICK_INTERVAL: Duration = Duration::from_millis(20);
const VOICE_STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(3);

/// Session, capture stream, and optional greeting constructed when a call is answered or placed.
pub struct CallVoiceSessionParts {
    pub session: CallAgentSession,
    pub capture: Box<dyn CallAudioCapture>,
    pub initial_greeting: Option<String>,
}

/// Factory wired into [`super::CallService`] to attach a live voice pipeline to answered calls.
pub trait CallVoiceFactory: Send + Sync {
    fn build_session(
        &self,
        modem_id: &str,
        call: &CallRecord,
        bridge: &BridgeHandle,
        max_call_duration_secs: u32,
    ) -> Result<CallVoiceSessionParts, DaemonError>;
}

/// Production voice factory for cellular calls using Chariox natural Piper speech
/// ([`PersistentPiperEngine`]), live local Whisper streaming transcription
/// ([`LocalWhisperCallTranscriber`]), and real ALSA call streams ([`AlsaCallBridge`]) opened on
/// the PCMs named by [`super::DspCallBridge`]'s [`BridgeHandle`].
pub struct AlsaCharioxVoiceFactory {
    pub alsa_bridge: AlsaCallBridge,
    pub voice_dir: PathBuf,
    pub dictation_model_path: PathBuf,
    pub voice: VoiceSpec,
    pub responder: Arc<dyn CallAgentResponder>,
    pub transcript_observer: Option<Arc<dyn CallTranscriptObserver>>,
    pub initial_greeting: Option<String>,
    pub offline_fallback_reply: Option<String>,
}

impl AlsaCharioxVoiceFactory {
    pub fn new(
        voice_dir: PathBuf,
        dictation_model_path: PathBuf,
        voice: VoiceSpec,
        responder: Arc<dyn CallAgentResponder>,
    ) -> Self {
        Self {
            alsa_bridge: AlsaCallBridge::new(),
            voice_dir,
            dictation_model_path,
            voice,
            responder,
            transcript_observer: None,
            initial_greeting: None,
            offline_fallback_reply: Some(DEFAULT_OFFLINE_FALLBACK_REPLY.to_string()),
        }
    }

    pub fn with_alsa_bridge(mut self, alsa_bridge: AlsaCallBridge) -> Self {
        self.alsa_bridge = alsa_bridge;
        self
    }

    pub fn with_transcript_observer(mut self, observer: Arc<dyn CallTranscriptObserver>) -> Self {
        self.transcript_observer = Some(observer);
        self
    }

    pub fn with_initial_greeting(mut self, greeting: impl Into<String>) -> Self {
        self.initial_greeting = Some(greeting.into());
        self
    }
}

impl CallVoiceFactory for AlsaCharioxVoiceFactory {
    fn build_session(
        &self,
        modem_id: &str,
        call: &CallRecord,
        bridge: &BridgeHandle,
        max_call_duration_secs: u32,
    ) -> Result<CallVoiceSessionParts, DaemonError> {
        let capture = self.alsa_bridge.open_capture(bridge)?;
        let sink = Arc::new(self.alsa_bridge.open_sink(bridge)?);
        let transcriber = Arc::new(
            LocalWhisperCallTranscriber::new(self.dictation_model_path.clone())
                .with_language(self.voice.language.clone()),
        );
        let tts = Arc::new(PersistentPiperEngine::new());

        let mut cfg = CallAgentConfig::new(
            call.id.clone(),
            modem_id,
            call.number.clone(),
            call.direction,
            self.voice_dir.clone(),
        );
        cfg.voice = self.voice.clone();
        cfg.max_call_duration_secs = max_call_duration_secs;
        cfg.streaming_partials = true;
        cfg.offline_fallback_reply = self.offline_fallback_reply.clone();

        let mut session =
            CallAgentSession::new(cfg, transcriber, Arc::clone(&self.responder), tts, sink);
        if let Some(observer) = self.transcript_observer.as_ref() {
            session = session.with_transcript_observer(Arc::clone(observer));
        }

        Ok(CallVoiceSessionParts {
            session,
            capture: Box::new(capture),
            initial_greeting: self.initial_greeting.clone(),
        })
    }
}

/// Default production responder used by the kernel's call service when answering calls through
/// the local Piper + Whisper pipeline before a custom Room-agent responder is attached.
pub struct DefaultCallAgentResponder;

impl DefaultCallAgentResponder {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DefaultCallAgentResponder {
    fn default() -> Self {
        Self::new()
    }
}

impl CallAgentResponder for DefaultCallAgentResponder {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        let lower = turn.caller_transcript.to_ascii_lowercase();
        let text = if lower.contains("goodbye") || lower.contains("bye") {
            "Thank you for calling. I have noted your message and will pass it on. Goodbye."
                .to_string()
        } else {
            "Thank you, I have noted your message and will pass it along right away. Is there anything else?"
                .to_string()
        };
        Box::pin(async move { Ok(text) })
    }
}

/// Default greeting spoken when the production call voice pipeline answers a call.
pub const DEFAULT_CALL_GREETING: &str = "Hello, this is the Chariox assistant. How can I help you?";

/// Handle to a running call voice task owned by [`super::CallService`].
pub(crate) struct ActiveCallVoiceTask {
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    abort_handle: AbortHandle,
    done_rx: oneshot::Receiver<Result<DuplexCallRunSummary, DaemonError>>,
}

impl ActiveCallVoiceTask {
    pub(crate) fn from_supervised(
        cancel: Arc<AtomicBool>,
        cancel_notify: Arc<Notify>,
        abort_handle: AbortHandle,
        done_rx: oneshot::Receiver<Result<DuplexCallRunSummary, DaemonError>>,
    ) -> Self {
        Self {
            cancel,
            cancel_notify,
            abort_handle,
            done_rx,
        }
    }

    pub(crate) fn signal_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        self.cancel_notify.notify_waiters();
    }

    pub(crate) async fn stop(self) -> Option<Result<DuplexCallRunSummary, DaemonError>> {
        self.signal_cancel();
        let abort_handle = self.abort_handle;
        match tokio::time::timeout(VOICE_STOP_JOIN_TIMEOUT, self.done_rx).await {
            Ok(Ok(result)) => Some(result),
            Ok(Err(_recv_err)) => None,
            Err(_elapsed) => {
                abort_handle.abort();
                None
            }
        }
    }

    pub(crate) fn abort_immediately(&self) {
        self.signal_cancel();
        self.abort_handle.abort();
    }
}

struct PartialTask {
    generation: u64,
    total_bytes: usize,
    handle: JoinHandle<Result<String, DaemonError>>,
}

/// Runs a full-duplex call voice loop with independent capture reading, 20 ms paced playback
/// replenishment, and background Whisper/Piper inference so audio keeps flowing and barge-in
/// interrupts promptly even during slow inference. Guarantees unconditional capture and playback
/// teardown on success, error, max duration, or cancellation.
pub async fn run_call_voice_duplex_owned(
    mut session: CallAgentSession,
    mut capture: Box<dyn CallAudioCapture>,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    initial_greeting: Option<String>,
) -> Result<DuplexCallRunSummary, DaemonError> {
    let mut summary = DuplexCallRunSummary {
        frames_processed: 0,
        turns_completed: 0,
        barge_in_count: 0,
        outbound_bytes_written: 0,
        ended_by_max_duration: false,
        cancelled: false,
    };

    let (frame_tx, mut frame_rx) =
        mpsc::channel::<Result<Vec<u8>, DaemonError>>(CAPTURE_CHANNEL_CAPACITY);
    let reader_cancel = Arc::clone(&cancel);
    let reader_thread = std::thread::Builder::new()
        .name("call-audio-capture".to_string())
        .spawn(move || {
            let mut buf = vec![0u8; VAD_FRAME_BYTES];
            while !reader_cancel.load(Ordering::Acquire) {
                match capture.read_16khz_frame(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if frame_tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = frame_tx.blocking_send(Err(error));
                        break;
                    }
                }
            }
            let _ = capture.stop_capture();
        })
        .map_err(|error| {
            super::refuse(
                "calls_audio_capture_failed",
                format!("Failed to start call audio capture thread: {error}."),
                true,
            )
        })?;

    let mut in_flight_tts: Option<JoinHandle<Result<Vec<u8>, DaemonError>>> = None;
    let mut in_flight_partial: Option<PartialTask> = None;
    let mut in_flight_turn: Option<
        JoinHandle<Result<Option<CompletedTurnInference>, DaemonError>>,
    > = None;
    let mut capture_eof = false;

    let run_result: Result<(), DaemonError> = async {
        if let Some(greeting) = initial_greeting.as_deref() {
            if let Some(first_sentence) = session.prepare_greeting_sentences(greeting) {
                in_flight_tts = Some(session.spawn_synthesize_sentence(first_sentence));
            }
        }

        let mut playback_tick = tokio::time::interval(OUTBOUND_TICK_INTERVAL);
        playback_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            if cancel.load(Ordering::Acquire) {
                summary.cancelled = true;
                break;
            }

            // Pre-synthesize the next queued sentence while current outbound PCM is playing so
            // sentence boundaries do not stall audio output.
            if in_flight_tts.is_none() {
                if let Some(next_sentence) = session.pop_next_pending_sentence() {
                    in_flight_tts = Some(session.spawn_synthesize_sentence(next_sentence));
                }
            }

            let has_outbound = session.has_outbound_pcm();
            let has_tts = in_flight_tts.is_some();
            let has_partial = in_flight_partial.is_some();
            let has_turn = in_flight_turn.is_some();

            if capture_eof && !has_outbound && !has_tts && !has_turn {
                break;
            }

            tokio::select! {
                biased;

                _ = cancel_notify.notified() => {
                    summary.cancelled = true;
                    break;
                }

                maybe_frame = frame_rx.recv(), if !capture_eof => {
                    match maybe_frame {
                        None => {
                            capture_eof = true;
                            if let Some(partial) = in_flight_partial.take() {
                                partial.handle.abort();
                            }
                        }
                        Some(Err(error)) => return Err(error),
                        Some(Ok(frame)) => {
                            summary.frames_processed += 1;
                            let elapsed_secs = (summary.frames_processed as u64 * 20) / 1000;
                            let inference_active = in_flight_tts.is_some() || in_flight_turn.is_some();
                            match session.ingest_caller_frame_nonblocking(&frame, elapsed_secs, inference_active)? {
                                NonBlockingFrameAction::Continue => {}
                                NonBlockingFrameAction::MaxDurationReached => {
                                    summary.ended_by_max_duration = true;
                                    break;
                                }
                                NonBlockingFrameAction::BargeInInterrupted => {
                                    if let Some(tts) = in_flight_tts.take() {
                                        tts.abort();
                                    }
                                    if let Some(turn) = in_flight_turn.take() {
                                        turn.abort();
                                    }
                                    if let Some(partial) = in_flight_partial.take() {
                                        partial.handle.abort();
                                    }
                                }
                                NonBlockingFrameAction::MaybePartial { generation, total_bytes, window } => {
                                    if in_flight_partial.is_none() {
                                        let handle = session.spawn_transcribe(window);
                                        in_flight_partial = Some(PartialTask {
                                            generation,
                                            total_bytes,
                                            handle,
                                        });
                                    }
                                }
                                NonBlockingFrameAction::FinishUtterance { utterance } => {
                                    if let Some(partial) = in_flight_partial.take() {
                                        partial.handle.abort();
                                    }
                                    if let Some(prev_turn) = in_flight_turn.take() {
                                        prev_turn.abort();
                                    }
                                    in_flight_turn = Some(session.spawn_turn_inference(utterance));
                                }
                            }
                        }
                    }
                }

                _ = playback_tick.tick(), if has_outbound => {
                    if let OutboundFrameResult::FrameWritten { bytes_written, .. } =
                        session.step_outbound_frame()?
                    {
                        summary.outbound_bytes_written += bytes_written;
                    }
                    session.finish_outbound_idle_if_empty(in_flight_tts.is_some());
                }

                tts_res = async {
                    in_flight_tts.as_mut().expect("guarded by has_tts").await
                }, if has_tts => {
                    in_flight_tts = None;
                    let pcm = tts_res.map_err(|error| {
                        super::refuse(
                            "calls_tts_failed",
                            format!("Background TTS task failed: {error}."),
                            true,
                        )
                    })??;
                    session.append_synthesized_pcm(pcm);
                    session.finish_outbound_idle_if_empty(false);
                }

                partial_res = async {
                    (&mut in_flight_partial.as_mut().expect("guarded by has_partial").handle).await
                }, if has_partial => {
                    let task = in_flight_partial.take().expect("guarded by has_partial");
                    if let Ok(Ok(raw_text)) = partial_res {
                        session.record_partial_transcript(task.generation, task.total_bytes, &raw_text);
                    }
                }

                turn_res = async {
                    in_flight_turn.as_mut().expect("guarded by has_turn").await
                }, if has_turn => {
                    in_flight_turn = None;
                    let completed = turn_res.map_err(|error| {
                        super::refuse(
                            "calls_agent_failed",
                            format!("Call turn inference task failed: {error}."),
                            true,
                        )
                    })??;
                    if let Some(turn_out) = completed {
                        summary.turns_completed += 1;
                        session.apply_completed_turn(turn_out);
                    }
                }
            }
        }
        Ok(())
    }
    .await;

    // Unconditional teardown: abort all background inference tasks, stop playback, and ensure
    // the capture thread calls `capture.stop_capture()` and exits before returning.
    if let Some(tts) = in_flight_tts.take() {
        tts.abort();
    }
    if let Some(partial) = in_flight_partial.take() {
        partial.handle.abort();
    }
    if let Some(turn) = in_flight_turn.take() {
        turn.abort();
    }
    let _ = session.abort_outbound();
    cancel.store(true, Ordering::Release);
    drop(frame_rx);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = reader_thread.join();
    })
    .await;

    summary.barge_in_count = session.barge_in_count();
    run_result?;
    Ok(summary)
}
