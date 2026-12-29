// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Keep capture and playback moving while the Phone Room agent listens or speaks.
use super::agent_loop::{
    CallAgentSession, CallAudioSink, CallFuture, CallLoopEvent, DuplexCallRunSummary,
    DuplexConversation, FrameAction, LoopStage, OutboundFrameResult,
};
use super::alsa_bridge::CallAudioCapture;
use super::playback_pacer::PlaybackPacer;
use crate::dictation::streaming::{pcm16_rms_dbfs, DEFAULT_SPEECH_THRESHOLD_DBFS, VAD_FRAME_BYTES};
use crate::error::DaemonError;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const CAPTURE_CHANNEL_CAPACITY: usize = 128;
const OUTBOUND_TICK_INTERVAL: Duration = Duration::from_millis(20);
/// Staggered retry delays when fallback TTS fails transiently (row 2498): waiting sentences stay
/// queued in order and are spoken as soon as voice recovers, with no arbitrary hang-up timer.
const TTS_RETRY_BACKOFFS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

fn tts_retry_delay(attempt: u32) -> Duration {
    let idx = usize::try_from(attempt.saturating_sub(1))
        .unwrap_or(TTS_RETRY_BACKOFFS.len() - 1)
        .min(TTS_RETRY_BACKOFFS.len() - 1);
    TTS_RETRY_BACKOFFS[idx]
}

/// Returns true when one sentence cannot be synthesized (timed out after 30 s, exceeded max
/// audio length, or produced empty audio even after the worker's own retry). The call stays
/// open and skips only that sentence so the rest of the reply and future turns are never blocked.
fn is_per_sentence_voice_error(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayTransport { code, message, .. } => {
            matches!(
                code.as_str(),
                "voice_synthesis_timeout" | "voice_output_too_long"
            ) || message.contains("produced empty audio")
        }
        _ => false,
    }
}

/// Returns true only when the voice error is permanent (no voice can come back, e.g. missing
/// local voice model or invalid credentials). Per-sentence failures skip that sentence instead,
/// and transient process/network failures stay retryable so an active call is never hung up
/// during a brief outage (row 2498).
fn is_unrecoverable_voice_error(error: &DaemonError) -> bool {
    if is_per_sentence_voice_error(error) {
        return false;
    }
    matches!(
        error,
        DaemonError::RelayTransport {
            retryable: false,
            ..
        } | DaemonError::ExternalRequestFailed {
            retryable: false,
            ..
        }
    )
}

type InFlightTts = (String, JoinHandle<Result<Vec<u8>, DaemonError>>);

/// Runs a full-duplex call voice loop with independent capture reading, 20 ms paced playback
/// replenishment, and background Whisper/Piper inference so audio keeps flowing and barge-in
/// interrupts promptly even during slow inference. Guarantees unconditional capture and playback
/// teardown on success, error, max duration, or cancellation.
pub async fn run_call_voice_duplex_owned(
    session: CallAgentSession,
    capture: Box<dyn CallAudioCapture>,
    cancel: Arc<AtomicBool>,
    conversation: impl DuplexConversation,
    initial_greeting: Option<String>,
) -> Result<DuplexCallRunSummary, DaemonError> {
    run_call_voice_duplex_with_tick(
        session,
        capture,
        cancel,
        conversation,
        initial_greeting,
        OUTBOUND_TICK_INTERVAL,
    )
    .await
}

pub(super) async fn run_call_voice_duplex_with_tick(
    mut session: CallAgentSession,
    mut capture: Box<dyn CallAudioCapture>,
    cancel: Arc<AtomicBool>,
    mut conversation: impl DuplexConversation,
    initial_greeting: Option<String>,
    outbound_tick_interval: Duration,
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

    let mut in_flight_tts: Option<InFlightTts> = None;
    let mut tts_retry_at: Option<tokio::time::Instant> = None;
    let mut tts_retry_attempt: u32 = 0;
    let mut warm_task: Option<JoinHandle<()>> = None;
    // A second utterance interrupts audio, not the preceding message. Poll
    // transcription in capture order, one recognition at a time.
    let mut turns: VecDeque<CallFuture<'static, String>> = VecDeque::new();
    let mut capture_eof = false;
    let mut pacer = PlaybackPacer::new();
    let sink = session.sink_arc();
    let speech_notify = conversation.speech_notify();
    schedule_warm_sink(&mut warm_task, &sink);

    let run_result: Result<(), DaemonError> = async {
        if let Some(greeting) = initial_greeting.as_deref() {
            if let Some(first_sentence) = session.prepare_greeting_sentences(greeting) {
                session.mark_opening_greeting_pending();
                let task = session.spawn_synthesize_sentence(first_sentence.clone());
                in_flight_tts = Some((first_sentence, task));
            }
        }

        let mut playback_tick = tokio::time::interval(outbound_tick_interval);
        playback_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if cancel.load(Ordering::Acquire) {
                summary.cancelled = true;
                break;
            }

            if capture_eof && tts_retry_at.is_some() {
                tts_retry_at = None;
                tts_retry_attempt = 0;
                session.clear_pending_sentences();
            }

            if !session.is_agent_speaking() && in_flight_tts.is_none() && tts_retry_at.is_none() {
                if let Some(speech) = conversation.next_speech(session.caller_speaking()) {
                    if let Some(first) = session.prepare_greeting_sentences(&speech) {
                        let task = session.spawn_synthesize_sentence(first.clone());
                        in_flight_tts = Some((first, task));
                    }
                }
            }
            // Keep at most one sentence ahead. Leave its result in the task
            // until playback drains so an interruption can discard the rest.
            if in_flight_tts.is_none() && tts_retry_at.is_none() && !capture_eof {
                if let Some(next_sentence) = session.pop_next_pending_sentence() {
                    let task = session.spawn_synthesize_sentence(next_sentence.clone());
                    in_flight_tts = Some((next_sentence, task));
                }
            }

            let has_outbound = session.has_outbound_pcm();
            let has_tts = in_flight_tts.is_some();
            let has_retry = tts_retry_at.is_some();
            let has_turn = !turns.is_empty();
            let wait_for_speech =
                !session.is_agent_speaking() && !has_tts && !has_retry && speech_notify.is_some();

            if capture_eof && !has_outbound && !has_tts && !has_retry && !has_turn {
                break;
            }

            tokio::select! {
                () = async {
                    speech_notify.as_ref().expect("guarded by wait_for_speech").notified().await;
                }, if wait_for_speech => {}
                () = async {
                    tokio::time::sleep_until(tts_retry_at.expect("guarded by has_retry")).await;
                }, if has_retry => {
                    tts_retry_at = None;
                }
                maybe_frame = frame_rx.recv(), if !capture_eof => {
                    let Some(frame) = maybe_frame else {
                        capture_eof = true;
                        continue;
                    };
                    summary.frames_processed += 1;
                    let elapsed_secs = (summary.frames_processed as u64 * 20) / 1000;
                    let frame = frame?;
                    let voiced = pcm16_rms_dbfs(&frame) > DEFAULT_SPEECH_THRESHOLD_DBFS;
                    conversation.on_stage(LoopStage::CallerFrame { voiced });
                    conversation.on_caller_sound(&frame, voiced);
                    let event = match session.ingest_frame(&frame, elapsed_secs)? {
                        FrameAction::Event(event) => event,
                        FrameAction::Transcribe => {
                            conversation.on_stage(LoopStage::Endpoint);
                            turns.push_back(session.take_transcription());
                            CallLoopEvent::Listening
                        }
                    };
                    match event {
                        CallLoopEvent::MaxDurationReached => {
                            summary.ended_by_max_duration = true;
                            break;
                        }
                        CallLoopEvent::BargeInInterrupted => {
                            pacer.reset_burst();
                            if let Some((_, tts)) = in_flight_tts.take() {
                                tts.abort();
                            }
                            tts_retry_at = None;
                            tts_retry_attempt = 0;
                            schedule_warm_sink(&mut warm_task, &sink);
                        }
                        CallLoopEvent::SpeechStarted => {
                            let _ = sink.reset_finished_playback();
                            schedule_warm_sink(&mut warm_task, &sink);
                        }
                        _ => {}
                    }
                    // A preview of the next turn must never replace a previous turn
                    // whose final transcript has yet to reach the conversation.
                    if turns.is_empty() && event == CallLoopEvent::Listening {
                        session.advance_caller_caption().await;
                    }
                    // Silence while recognition is working is still the caller's turn.
                    let event = if !turns.is_empty() && event == CallLoopEvent::Silent {
                        CallLoopEvent::Listening
                    } else {
                        event
                    };
                    conversation.on_event(&event, session.is_agent_speaking());
                }
                _ = playback_tick.tick() => {
                    if !has_outbound {
                        session.update_speaking(has_tts || has_retry);
                        if !session.is_agent_speaking() {
                            session.finish_outbound_playback()?;
                            pacer.reset_burst();
                        } else {
                            // Waiting for the next sentence's speech is a pause in the reply,
                            // not local tick lag.
                            pacer.note_tick(Instant::now());
                        }
                        continue;
                    }
                    flush_due_outbound(&mut session, &mut pacer, &mut summary, &mut conversation, has_tts || has_retry)?;
                    session.update_speaking(has_tts || has_retry);
                    if !session.is_agent_speaking() {
                        pacer.reset_burst();
                        // Between two sentences of one reply the line is briefly idle; the reply ends with the last.
                        if !has_tts && !has_retry {
                            conversation.on_stage(LoopStage::ReplyFinished);
                        }
                    }
                }

                tts_res = async {
                    (&mut in_flight_tts.as_mut().expect("guarded by has_tts").1).await
                }, if has_tts && !has_outbound => {
                    let (sentence, _) = in_flight_tts.take().expect("guarded by has_tts");
                    let pcm = match tts_res {
                        Ok(Ok(pcm)) => {
                            tts_retry_attempt = 0;
                            tts_retry_at = None;
                            pcm
                        }
                        Ok(Err(error)) => {
                            if is_unrecoverable_voice_error(&error) {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "call voice cannot recover; ending call",
                                    serde_json::json!({
                                        "call_id": session.call_id(),
                                        "error": error.to_string(),
                                    }),
                                );
                                return Err(error);
                            }
                            session.clear_opening_greeting_pending();
                            if is_per_sentence_voice_error(&error) {
                                tts_retry_attempt = 0;
                                tts_retry_at = None;
                                pacer.reset_burst();
                                conversation.on_sentence_not_said(&sentence, &error.to_string());
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "skipping sentence that call voice could not synthesize; keeping call open",
                                    serde_json::json!({
                                        "call_id": session.call_id(),
                                        "error": error.to_string(),
                                    }),
                                );
                                continue;
                            }
                            session.requeue_pending_sentence_front(sentence);
                            tts_retry_attempt = tts_retry_attempt.saturating_add(1);
                            let retry_in = tts_retry_delay(tts_retry_attempt);
                            tts_retry_at = Some(tokio::time::Instant::now() + retry_in);
                            session.update_speaking(true);
                            pacer.reset_burst();
                            if tts_retry_attempt == 1 || tts_retry_attempt.is_multiple_of(5) {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "call voice clip synthesis failed; keeping call open and queued sentences",
                                    serde_json::json!({
                                        "call_id": session.call_id(),
                                        "attempt": tts_retry_attempt,
                                        "retry_ms": retry_in.as_millis() as u64,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                            continue;
                        }
                        Err(error) => {
                            session.clear_opening_greeting_pending();
                            session.requeue_pending_sentence_front(sentence);
                            tts_retry_attempt = tts_retry_attempt.saturating_add(1);
                            let retry_in = tts_retry_delay(tts_retry_attempt);
                            tts_retry_at = Some(tokio::time::Instant::now() + retry_in);
                            session.update_speaking(true);
                            pacer.reset_burst();
                            if tts_retry_attempt == 1 || tts_retry_attempt.is_multiple_of(5) {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "background TTS task failed; keeping call open and queued sentences",
                                    serde_json::json!({
                                        "call_id": session.call_id(),
                                        "attempt": tts_retry_attempt,
                                        "retry_ms": retry_in.as_millis() as u64,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                            continue;
                        }
                    };
                    conversation.on_stage(LoopStage::SynthFirstAudio);
                    session.enqueue_outbound_pcm(pcm);
                    // Flush the first due pre-fill frames immediately rather than waiting up to
                    // 20 ms for the next playback tick (row 1245).
                    flush_due_outbound(&mut session, &mut pacer, &mut summary, &mut conversation, false)?;
                    session.update_speaking(false);
                    if !session.is_agent_speaking() {
                        pacer.reset_burst();
                        conversation.on_stage(LoopStage::ReplyFinished);
                    }
                }

                text = async { turns.front_mut().expect("pending transcription").await }, if has_turn => {
                    turns.pop_front();
                    let text = match text {
                        Ok(text) => text,
                        Err(error) => {
                            if is_unrecoverable_voice_error(&error) {
                                crate::logging::warn_with_fields(
                                    "calls.voice",
                                    "caller transcription cannot recover; ending call",
                                    serde_json::json!({
                                        "call_id": session.call_id(),
                                        "error": error.to_string(),
                                    }),
                                );
                                return Err(error);
                            }
                            crate::logging::warn_with_fields(
                                "calls.voice",
                                "caller transcription failed; keeping call open",
                                serde_json::json!({
                                    "call_id": session.call_id(),
                                    "error": error.to_string(),
                                }),
                            );
                            conversation.on_event(&CallLoopEvent::Listening, session.is_agent_speaking());
                            continue;
                        }
                    };
                    conversation.on_stage(LoopStage::Recognized);
                    let event = match session.deliver_transcript(text).await {
                        Ok(event) => event,
                        Err(error) => {
                            crate::logging::warn_with_fields(
                                "calls.voice",
                                "call turn reply failed; keeping call open",
                                serde_json::json!({
                                    "call_id": session.call_id(),
                                    "error": error.to_string(),
                                }),
                            );
                            conversation.on_event(&CallLoopEvent::Listening, session.is_agent_speaking());
                            continue;
                        }
                    };
                    if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
                        summary.turns_completed += 1;
                    }
                    conversation.on_event(&event, session.is_agent_speaking());
                    if !turns.is_empty() || session.caller_speaking() {
                        conversation.on_event(&CallLoopEvent::Listening, session.is_agent_speaking());
                    }
                }
            }
        }
        Ok(())
    }
    .await;

    // Unconditional teardown: abort all background inference tasks, stop playback, and ensure
    // the capture thread calls `capture.stop_capture()` and exits before returning.
    if let Some((_, tts)) = in_flight_tts.take() {
        tts.abort();
    }
    if let Some(task) = warm_task.take() {
        let _ = task.await;
    }
    drop(turns);
    let _ = session.abort_outbound_playback();
    cancel.store(true, Ordering::Release);
    drop(frame_rx);
    let _ = tokio::task::spawn_blocking(move || {
        let _ = reader_thread.join();
    })
    .await;

    pacer.log_call_summary(
        session.call_id(),
        "cascade",
        session.sink_underrun_count(),
        0,
        session.sink_spawn_count(),
        u32::try_from(session.barge_in_count()).unwrap_or(u32::MAX),
    );
    summary.barge_in_count = session.barge_in_count();
    run_result?;
    Ok(summary)
}

fn schedule_warm_sink(warm_task: &mut Option<JoinHandle<()>>, sink: &Arc<dyn CallAudioSink>) {
    if warm_task.as_ref().is_some_and(|task| !task.is_finished()) {
        return;
    }
    let sink = Arc::clone(sink);
    *warm_task = Some(tokio::task::spawn_blocking(move || {
        let _ = sink.warm_playback();
    }));
}

fn flush_due_outbound(
    session: &mut CallAgentSession,
    pacer: &mut PlaybackPacer,
    summary: &mut DuplexCallRunSummary,
    conversation: &mut impl DuplexConversation,
    has_tts: bool,
) -> Result<(), DaemonError> {
    let due = pacer.frames_due(Instant::now());
    for _ in 0..due {
        if !session.has_outbound_pcm() {
            break;
        }
        if let OutboundFrameResult::FrameWritten { bytes_written, .. } =
            session.step_outbound_frame_with_in_flight(has_tts)?
        {
            summary.outbound_bytes_written += bytes_written;
            pacer.record_frame_written();
            conversation.on_stage(LoopStage::AudioOut);
        }
    }
    Ok(())
}
