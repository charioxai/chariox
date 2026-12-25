use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::agent_loop::{
    normalize_call_pcm, resample_pcm16_linear, BufferCallAudioSink, CallAgentConfig,
    CallAgentResponder, CallAgentSession, CallAgentTurn, CallAudioDebugConfig, CallFuture,
    CallLoopEvent, CallTranscriber, LocalCallTranscriber, OutboundFrameResult,
};
use super::bridge::DEFAULT_CALL_SAMPLE_RATE_HZ;
use super::modem::ModemCallDirection;
use crate::dictation::streaming::{
    pcm16_rms_dbfs, CALL_HANGOVER_FRAMES, CALL_MIN_SPEECH_FRAMES, CALL_MIN_UTTERANCE_SPEECH_FRAMES,
    VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine};

fn sine_pcm16(sample_rate_hz: u32, freq_hz: f32, duration_ms: usize, amplitude: i16) -> Vec<u8> {
    let total_samples = (sample_rate_hz as usize * duration_ms) / 1000;
    let mut out = Vec::with_capacity(total_samples * 2);
    for idx in 0..total_samples {
        let phase = 2.0 * std::f32::consts::PI * freq_hz * (idx as f32) / (sample_rate_hz as f32);
        let sample = (phase.sin() * f32::from(amplitude)) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn speech_frame_20ms(amplitude: i16) -> Vec<u8> {
    sine_pcm16(DEFAULT_CALL_SAMPLE_RATE_HZ, 440.0, 20, amplitude)
}

fn silence_frame_20ms() -> Vec<u8> {
    vec![0_u8; VAD_FRAME_BYTES]
}

struct MockTranscriber {
    early: bool,
    responses: Mutex<VecDeque<String>>,
    received_bytes: Mutex<Vec<usize>>,
}

impl MockTranscriber {
    fn new(responses: &[&str]) -> Self {
        Self {
            early: false,
            responses: Mutex::new(responses.iter().map(|s| (*s).to_string()).collect()),
            received_bytes: Mutex::new(Vec::new()),
        }
    }

    fn received_bytes(&self) -> Vec<usize> {
        self.received_bytes.lock().unwrap().clone()
    }
}

impl CallTranscriber for MockTranscriber {
    fn early_decode(&self) -> bool {
        self.early
    }
    fn transcribe_16khz_pcm<'a>(&'a self, pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        self.received_bytes
            .lock()
            .unwrap()
            .push(pcm_16khz_s16le.len());
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default();
        Box::pin(async move { Ok(next) })
    }
}

struct MockResponder {
    replies: Mutex<VecDeque<String>>,
    seen_turns: Mutex<Vec<CallAgentTurn>>,
}

impl MockResponder {
    fn new(replies: &[&str]) -> Self {
        Self {
            replies: Mutex::new(replies.iter().map(|s| (*s).to_string()).collect()),
            seen_turns: Mutex::new(Vec::new()),
        }
    }

    fn seen_turns(&self) -> Vec<CallAgentTurn> {
        self.seen_turns.lock().unwrap().clone()
    }
}

impl CallAgentResponder for MockResponder {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        self.seen_turns.lock().unwrap().push(turn);
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { Ok(reply) })
    }
}

struct MockTtsEngine {
    sample_rate_hz: u32,
    duration_ms: usize,
    seen_texts: Mutex<Vec<String>>,
}

impl MockTtsEngine {
    fn new(sample_rate_hz: u32, duration_ms: usize) -> Self {
        Self {
            sample_rate_hz,
            duration_ms,
            seen_texts: Mutex::new(Vec::new()),
        }
    }

    fn seen_texts(&self) -> Vec<String> {
        self.seen_texts.lock().unwrap().clone()
    }
}

impl TtsEngine for MockTtsEngine {
    fn synthesize(
        &self,
        _dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.seen_texts.lock().unwrap().push(text.to_string());
        Ok(SynthesizedAudio {
            pcm: sine_pcm16(self.sample_rate_hz, 660.0, self.duration_ms, 8_000),
            sample_rate_hz: self.sample_rate_hz,
        })
    }

    fn release(&self) {}
}

#[test]
fn resample_pcm16_linear_converts_rates_and_handles_edge_cases() {
    // 22,050 Hz -> 16,000 Hz: 1.0 s should resample cleanly to 16,000 samples (32,000 bytes).
    let src_22k = sine_pcm16(22_050, 440.0, 1_000, 12_000);
    let dst_16k = resample_pcm16_linear(&src_22k, 22_050, 16_000);
    assert_eq!(dst_16k.len(), 16_000 * 2);
    let src_rms = pcm16_rms_dbfs(&src_22k);
    let dst_rms = pcm16_rms_dbfs(&dst_16k);
    assert!(
        (src_rms - dst_rms).abs() < 1.0,
        "RMS drifted across 22.05k->16k resample: src={src_rms:.2} dBFS, dst={dst_rms:.2} dBFS"
    );

    // 24,000 Hz -> 16,000 Hz (cloud TTS rate).
    let src_24k = sine_pcm16(24_000, 440.0, 500, 10_000);
    let dst_from_24k = resample_pcm16_linear(&src_24k, 24_000, 16_000);
    assert_eq!(dst_from_24k.len(), 8_000 * 2);

    // 16,000 Hz identity preserves exact bytes.
    let src_16k = sine_pcm16(16_000, 440.0, 100, 9_000);
    assert_eq!(resample_pcm16_linear(&src_16k, 16_000, 16_000), src_16k);

    // Empty, single-byte, odd-byte, and zero-rate safety.
    assert!(resample_pcm16_linear(&[], 22_050, 16_000).is_empty());
    assert!(resample_pcm16_linear(&[0x42], 22_050, 16_000).is_empty());
    assert!(resample_pcm16_linear(&src_16k, 0, 16_000).is_empty());
    assert!(resample_pcm16_linear(&src_16k, 16_000, 0).is_empty());

    let mut odd_16k = src_16k.clone();
    odd_16k.push(0xFF);
    assert_eq!(resample_pcm16_linear(&odd_16k, 16_000, 16_000), src_16k);

    let mut odd_22k = src_22k.clone();
    odd_22k.push(0x7F);
    assert_eq!(
        resample_pcm16_linear(&odd_22k, 22_050, 16_000).len(),
        32_000
    );
}

#[tokio::test]
async fn call_agent_turn_taking_strips_markdown_code_and_resamples_to_sink() {
    let transcriber = Arc::new(MockTranscriber::new(&["What is the build status?"]));
    let responder = Arc::new(MockResponder::new(&[
        "The build finished with zero errors.\n```rs\nfn main() { println!(\"secret\"); }\n```\n2026-12-05T04:00:00Z INFO build_runner: ok",
    ]));
    let tts = Arc::new(MockTtsEngine::new(22_050, 500));
    let sink = Arc::new(BufferCallAudioSink::new());

    let config = CallAgentConfig::new(
        "7",
        "0",
        "+14155550101",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink.clone(),
    );

    let speech = speech_frame_20ms(10_000);
    let silence = silence_frame_20ms();

    // Feed pre-onset speech frames (Silent) + onset frame triggers SpeechStarted.
    for idx in 0..CALL_MIN_SPEECH_FRAMES {
        let event = session.feed_caller_frame(&speech, 1).await.unwrap();
        if idx + 1 < CALL_MIN_SPEECH_FRAMES {
            assert_eq!(event, CallLoopEvent::Silent);
        } else {
            assert_eq!(event, CallLoopEvent::SpeechStarted);
        }
    }

    // Feed additional speech frames to exceed CALL_MIN_UTTERANCE_SPEECH_FRAMES.
    for _ in 0..CALL_MIN_UTTERANCE_SPEECH_FRAMES {
        assert_eq!(
            session.feed_caller_frame(&speech, 1).await.unwrap(),
            CallLoopEvent::Listening
        );
    }

    // Feed hangover silence frames; final frame completes the turn.
    let mut completed = None;
    for _ in 0..CALL_HANGOVER_FRAMES {
        let event = session.feed_caller_frame(&silence, 2).await.unwrap();
        if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
            completed = Some(event);
        }
    }

    let Some(CallLoopEvent::TurnCompleted {
        caller_transcript,
        spoken_reply,
        outbound_pcm_bytes,
        barge_in_count,
    }) = completed
    else {
        panic!("expected TurnCompleted after hangover silence");
    };

    assert_eq!(caller_transcript, "What is the build status?");
    assert_eq!(spoken_reply, "The build finished with zero errors.");
    assert!(!spoken_reply.contains("fn main"));
    assert!(!spoken_reply.contains("INFO"));
    // 500 ms at 16,000 Hz mono s16le = 16,000 bytes, queued for paced/interruptible playback.
    assert_eq!(outbound_pcm_bytes, 16_000);
    assert_eq!(barge_in_count, 0);
    assert!(session.is_agent_speaking());
    assert_eq!(session.remaining_outbound_bytes(), 16_000);
    while session.step_outbound_frame().unwrap() != OutboundFrameResult::Idle {}
    assert_eq!(sink.total_bytes_written(), 16_000);
    assert_eq!(sink.stop_count(), 0);
    assert!(!session.is_agent_speaking());

    // Verify responder received exact call metadata.
    let turns = responder.seen_turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].call_id, "7");
    assert_eq!(turns[0].modem_id, "0");
    assert_eq!(turns[0].caller_number, "+14155550101");
    assert_eq!(turns[0].direction, ModemCallDirection::Incoming);
    assert_eq!(turns[0].caller_transcript, "What is the build status?");

    // Verify TTS engine only saw stripped spoken prose.
    assert_eq!(
        tts.seen_texts(),
        vec!["The build finished with zero errors.".to_string()]
    );
    // Verify pre-roll preserved the pre-onset speech frames too.
    assert!(transcriber.received_bytes()[0] >= (CALL_MIN_SPEECH_FRAMES + 5) * VAD_FRAME_BYTES);
}

#[tokio::test]
async fn mid_playback_barge_in_stops_sink_drops_remaining_chunks_and_captures_interruption() {
    let transcriber = Arc::new(MockTranscriber::new(&["Stop, cancel the deploy."]));
    let responder = Arc::new(MockResponder::new(&["Deploy cancelled."]));
    let tts = Arc::new(MockTtsEngine::new(22_050, 1_000));
    let sink = Arc::new(BufferCallAudioSink::new());

    let mut config = CallAgentConfig::new(
        "9",
        "0",
        "+14155550199",
        ModemCallDirection::Outgoing,
        PathBuf::from("/unused"),
    );
    config.outbound_chunk_bytes = VAD_FRAME_BYTES;
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink.clone(),
    );

    // Start a 1.0 s reply (32,000 bytes = 50 chunks of 640 bytes) in interruptible chunked mode.
    let prepared = session
        .start_reply_playback("Deploying the production release across all clusters now.")
        .await
        .unwrap();
    assert_eq!(prepared.outbound_pcm_bytes, 32_000);
    assert!(session.is_agent_speaking());
    assert_eq!(session.remaining_outbound_bytes(), 32_000);

    // Stream 5 outbound frames (100 ms = 3,200 bytes) while caller is silent.
    let silence = silence_frame_20ms();
    for _ in 0..5 {
        let step = session.step_outbound_frame().unwrap();
        assert!(matches!(
            step,
            OutboundFrameResult::FrameWritten {
                bytes_written: VAD_FRAME_BYTES,
                ..
            }
        ));
        assert_eq!(
            session.feed_caller_frame(&silence, 5).await.unwrap(),
            CallLoopEvent::Silent
        );
    }
    assert_eq!(sink.total_bytes_written(), 5 * VAD_FRAME_BYTES);
    assert_eq!(
        session.remaining_outbound_bytes(),
        32_000 - 5 * VAD_FRAME_BYTES
    );

    // Caller interrupts mid-playback.
    let speech = speech_frame_20ms(12_000);
    let mut saw_barge_in = false;
    for _ in 0..CALL_MIN_SPEECH_FRAMES {
        let _ = session.step_outbound_frame().unwrap();
        let event = session.feed_caller_frame(&speech, 6).await.unwrap();
        if event == CallLoopEvent::BargeInInterrupted {
            saw_barge_in = true;
            break;
        }
    }
    assert!(
        saw_barge_in,
        "expected BargeInInterrupted on caller speech onset"
    );
    assert_eq!(sink.stop_count(), 1);
    assert!(!session.is_agent_speaking());
    assert_eq!(session.remaining_outbound_bytes(), 0);
    assert_eq!(session.barge_in_count(), 1);
    assert_eq!(
        session.step_outbound_frame().unwrap(),
        OutboundFrameResult::Idle
    );

    let bytes_emitted_before_stop = sink.total_bytes_written();
    assert!(
        bytes_emitted_before_stop < prepared.outbound_pcm_bytes,
        "remaining unplayed outbound chunks must be dropped on barge-in"
    );

    // Caller finishes interrupting utterance; session transitions cleanly into TurnCompleted.
    for _ in 0..CALL_MIN_UTTERANCE_SPEECH_FRAMES {
        assert_eq!(
            session.feed_caller_frame(&speech, 6).await.unwrap(),
            CallLoopEvent::Listening
        );
    }
    let mut completed = None;
    for _ in 0..CALL_HANGOVER_FRAMES {
        let event = session.feed_caller_frame(&silence, 7).await.unwrap();
        if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
            completed = Some(event);
        }
    }
    let Some(CallLoopEvent::TurnCompleted {
        caller_transcript,
        spoken_reply,
        outbound_pcm_bytes,
        barge_in_count,
    }) = completed
    else {
        panic!("expected TurnCompleted after barge-in utterance ended");
    };
    assert_eq!(caller_transcript, "Stop, cancel the deploy.");
    assert_eq!(spoken_reply, "Deploy cancelled.");
    assert_eq!(outbound_pcm_bytes, 32_000);
    assert_eq!(barge_in_count, 1);
    assert_eq!(responder.seen_turns().len(), 1);
}

#[tokio::test]
async fn max_call_duration_stops_playback_and_refuses_further_processing() {
    let transcriber = Arc::new(MockTranscriber::new(&["should never run"]));
    let responder = Arc::new(MockResponder::new(&["should never reply"]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 500));
    let sink = Arc::new(BufferCallAudioSink::new());

    let mut config = CallAgentConfig::new(
        "12",
        "0",
        "+14155550123",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    config.max_call_duration_secs = 60;
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts,
        sink.clone(),
    );

    // Queue outbound audio so agent is actively speaking when deadline arrives.
    session.start_reply_playback("Hello there.").await.unwrap();
    assert!(session.is_agent_speaking());
    assert!(session.remaining_outbound_bytes() > 0);

    let speech = speech_frame_20ms(10_000);
    assert_eq!(
        session.feed_caller_frame(&speech, 60).await.unwrap(),
        CallLoopEvent::MaxDurationReached
    );
    assert_eq!(sink.stop_count(), 1);
    assert!(!session.is_agent_speaking());
    assert_eq!(session.remaining_outbound_bytes(), 0);
    assert_eq!(
        session.step_outbound_frame().unwrap(),
        OutboundFrameResult::Idle
    );

    // Subsequent frames remain terminated and never invoke STT or responder.
    assert_eq!(
        session.feed_caller_frame(&speech, 61).await.unwrap(),
        CallLoopEvent::MaxDurationReached
    );
    assert!(transcriber.received_bytes().is_empty());
    assert!(responder.seen_turns().is_empty());
}

#[tokio::test]
async fn caller_utterance_buffer_is_bounded_and_empty_transcript_skips_agent() {
    let transcriber = Arc::new(MockTranscriber::new(&["   "]));
    let responder = Arc::new(MockResponder::new(&["should not be called"]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 200));
    let sink = Arc::new(BufferCallAudioSink::new());

    let mut config = CallAgentConfig::new(
        "15",
        "0",
        "+14155550155",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    config.max_utterance_bytes = VAD_FRAME_BYTES * 4;
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink,
    );

    let speech = speech_frame_20ms(10_000);
    let silence = silence_frame_20ms();

    for _ in 0..(CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4) {
        let _ = session.feed_caller_frame(&speech, 1).await.unwrap();
    }
    assert_eq!(session.buffered_utterance_bytes(), VAD_FRAME_BYTES * 4);

    let mut saw_empty = false;
    for _ in 0..CALL_HANGOVER_FRAMES {
        if session.feed_caller_frame(&silence, 2).await.unwrap() == CallLoopEvent::EmptyTranscript {
            saw_empty = true;
        }
    }
    assert!(
        saw_empty,
        "expected EmptyTranscript when STT returns whitespace"
    );
    assert_eq!(transcriber.received_bytes(), vec![VAD_FRAME_BYTES * 4]);
    assert!(responder.seen_turns().is_empty());
    assert!(tts.seen_texts().is_empty());
}

#[tokio::test]
async fn oversized_chunk_with_onset_and_hangover_finishes_utterance_once_without_duplicate_turn() {
    let transcriber = Arc::new(MockTranscriber::new(&["Check status."]));
    let responder = Arc::new(MockResponder::new(&["Everything is green."]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 320));
    let sink = Arc::new(BufferCallAudioSink::new());

    let config = CallAgentConfig::new(
        "90",
        "0",
        "+14155550190",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink,
    );

    let speech = speech_frame_20ms(10_000);
    let silence = silence_frame_20ms();
    let mut oversized = Vec::with_capacity(
        VAD_FRAME_BYTES * (CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4 + CALL_HANGOVER_FRAMES),
    );
    for _ in 0..(CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4) {
        oversized.extend_from_slice(&speech);
    }
    for _ in 0..CALL_HANGOVER_FRAMES {
        oversized.extend_from_slice(&silence);
    }

    let first = session.feed_caller_frame(&oversized, 1).await.unwrap();
    assert!(matches!(first, CallLoopEvent::TurnCompleted { .. }));
    assert_eq!(transcriber.received_bytes().len(), 1);
    assert_eq!(responder.seen_turns().len(), 1);
    assert_eq!(tts.seen_texts().len(), 1);

    // Next silent frame must NOT fire a duplicate finish_utterance() from deferred SpeechEnded.
    let followup = session.feed_caller_frame(&silence, 2).await.unwrap();
    assert_eq!(followup, CallLoopEvent::Silent);
    assert_eq!(transcriber.received_bytes().len(), 1);
    assert_eq!(responder.seen_turns().len(), 1);
    assert_eq!(tts.seen_texts().len(), 1);
}

#[tokio::test]
async fn oversized_barge_in_chunk_with_onset_and_hangover_completes_on_followup_silence() {
    let transcriber = Arc::new(MockTranscriber::new(&["Stop the deploy."]));
    let responder = Arc::new(MockResponder::new(&["Deploy stopped."]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 1_600));
    let sink = Arc::new(BufferCallAudioSink::new());

    let config = CallAgentConfig::new(
        "92",
        "0",
        "+14155550192",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink.clone(),
    );

    // Agent is actively speaking when an oversized onset+hangover barge-in chunk arrives.
    session
        .start_reply_playback("Deploying across all clusters now.")
        .await
        .unwrap();
    assert!(session.is_agent_speaking());

    let speech = speech_frame_20ms(10_000);
    let silence = silence_frame_20ms();
    let mut oversized = Vec::with_capacity(
        VAD_FRAME_BYTES * (CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4 + CALL_HANGOVER_FRAMES),
    );
    for _ in 0..(CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4) {
        oversized.extend_from_slice(&speech);
    }
    for _ in 0..CALL_HANGOVER_FRAMES {
        oversized.extend_from_slice(&silence);
    }

    assert_eq!(
        session.feed_caller_frame(&oversized, 5).await.unwrap(),
        CallLoopEvent::BargeInInterrupted
    );
    assert_eq!(session.barge_in_count(), 1);
    assert!(!session.is_agent_speaking());
    assert_eq!(sink.stop_count(), 1);

    // Follow-up silence drains pending_utterance_finish once instead of stranding utterance_pcm.
    let completed = session.feed_caller_frame(&silence, 6).await.unwrap();
    assert!(matches!(
        completed,
        CallLoopEvent::TurnCompleted {
            ref caller_transcript,
            ref spoken_reply,
            barge_in_count: 1,
            ..
        } if caller_transcript == "Stop the deploy." && spoken_reply == "Deploy stopped."
    ));
    assert_eq!(transcriber.received_bytes().len(), 1);
    assert_eq!(responder.seen_turns().len(), 1);

    // Subsequent silence stays Silent without duplicate turns.
    assert_eq!(
        session.feed_caller_frame(&silence, 7).await.unwrap(),
        CallLoopEvent::Silent
    );
    assert_eq!(transcriber.received_bytes().len(), 1);
    assert_eq!(responder.seen_turns().len(), 1);
}

#[tokio::test]
async fn outbound_playback_and_stream_reply_enforce_max_duration_and_ended_state() {
    let transcriber = Arc::new(MockTranscriber::new(&["Hello"]));
    let responder = Arc::new(MockResponder::new(&["Hi"]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 1_600));
    let sink = Arc::new(BufferCallAudioSink::new());

    let mut config = CallAgentConfig::new(
        "91",
        "0",
        "+14155550191",
        ModemCallDirection::Outgoing,
        PathBuf::from("/unused"),
    );
    config.max_call_duration_secs = 60;
    let mut session =
        CallAgentSession::new(config, transcriber, responder, tts.clone(), sink.clone());

    let silence = silence_frame_20ms();
    let outcome = session
        .stream_reply_interruptible("Still talking past limit.", &[&silence], 60)
        .await
        .unwrap();
    assert_eq!(outcome.event, CallLoopEvent::MaxDurationReached);
    assert_eq!(outcome.emitted_bytes, 0);
    assert_eq!(outcome.total_outbound_bytes, 0);
    assert!(session.is_ended());
    assert!(tts.seen_texts().is_empty());
    assert!(sink.take_pcm_bytes().is_empty());

    // Once ended, direct start_reply_playback / enqueue_outbound_pcm / step_outbound_frame stay idle.
    let prepared = session
        .start_reply_playback("Should not synthesize after call ended.")
        .await
        .unwrap();
    assert_eq!(prepared.outbound_pcm_bytes, 0);
    assert!(tts.seen_texts().is_empty());

    session.enqueue_outbound_pcm(vec![1, 2, 3, 4]);
    assert!(!session.is_agent_speaking());
    assert_eq!(
        session.step_outbound_frame().unwrap(),
        OutboundFrameResult::Idle
    );
    assert!(sink.take_pcm_bytes().is_empty());
}

#[tokio::test]
async fn default_mode_barge_in_after_turn_completed_stops_playback_and_drops_remaining_chunks() {
    let transcriber = Arc::new(MockTranscriber::new(&[
        "Give me the full cluster status.",
        "Stop, cancel the deploy.",
    ]));
    let responder = Arc::new(MockResponder::new(&[
        "Deploying across all clusters now, please hold while every region completes.",
        "Deploy cancelled.",
    ]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 1_000));
    let sink = Arc::new(BufferCallAudioSink::new());

    // Default CallAgentConfig::new — no special deferred playback flag required.
    let config = CallAgentConfig::new(
        "95",
        "0",
        "+447700900456",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink.clone(),
    );

    let speech = speech_frame_20ms(10_000);
    let silence = silence_frame_20ms();

    // Complete Turn 1 via normal feed_caller_frame flow.
    for _ in 0..(CALL_MIN_UTTERANCE_SPEECH_FRAMES + 4) {
        let _ = session.feed_caller_frame(&speech, 1).await.unwrap();
    }
    let mut turn1 = None;
    for _ in 0..CALL_HANGOVER_FRAMES {
        let event = session.feed_caller_frame(&silence, 2).await.unwrap();
        if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
            turn1 = Some(event);
        }
    }
    let Some(CallLoopEvent::TurnCompleted {
        outbound_pcm_bytes, ..
    }) = turn1
    else {
        panic!("expected TurnCompleted for Turn 1");
    };
    assert_eq!(outbound_pcm_bytes, 32_000);
    assert!(
        session.is_agent_speaking(),
        "default mode must keep agent_speaking active for interruptible playback"
    );
    assert_eq!(session.remaining_outbound_bytes(), 32_000);

    // Emit 3 chunks (60 ms) then interrupt with caller speech.
    for _ in 0..3 {
        assert!(matches!(
            session.step_outbound_frame().unwrap(),
            OutboundFrameResult::FrameWritten { .. }
        ));
    }
    let mut saw_barge_in = false;
    for _ in 0..CALL_MIN_SPEECH_FRAMES {
        let _ = session.step_outbound_frame().unwrap();
        if session.feed_caller_frame(&speech, 3).await.unwrap() == CallLoopEvent::BargeInInterrupted
        {
            saw_barge_in = true;
            break;
        }
    }
    assert!(
        saw_barge_in,
        "caller speech over a default-mode TurnCompleted reply must trigger barge-in"
    );
    assert_eq!(sink.stop_count(), 1);
    assert!(!session.is_agent_speaking());
    assert_eq!(session.remaining_outbound_bytes(), 0);
    assert!(sink.total_bytes_written() < outbound_pcm_bytes);
}

struct LiveCallResponder;

impl CallAgentResponder for LiveCallResponder {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        let lower = turn.caller_transcript.to_ascii_lowercase();
        let response =
            if lower.contains("cancel") || lower.contains("stop") || lower.contains("deploy") {
                "Understood. The deploy is cancelled.".to_string()
            } else {
                "The build finished with zero errors.\n```rs\nfn main() {}\n```".to_string()
            };
        Box::pin(async move { Ok(response) })
    }
}

fn resolve_live_cache_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("CHARIOX_VOICE_LIVE_CACHE") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("CHARIOX_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("live-cache");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".chariox")
        .join("dev")
        .join("voice")
        .join("live-cache")
}

#[ignore = "uses real Piper and Whisper models from CHARIOX_VOICE_LIVE_CACHE"]
#[tokio::test]
async fn live_call_agent_loop_piper_whisper_roundtrip_and_barge_in() {
    let cache_root = resolve_live_cache_root();
    let voice_dir = cache_root.join("voice");
    let dictation_dir = cache_root.join("dictation");
    let voice = VoiceSpec::default_en();
    let piper = Arc::new(crate::calls::PersistentPiperEngine::new());
    let transcriber = Arc::new(LocalCallTranscriber::for_phone_call(
        crate::dictation::DictationService::new(dictation_dir.clone()),
        "owner",
    ));
    let responder = Arc::new(LiveCallResponder);
    let sink = Arc::new(BufferCallAudioSink::new());

    assert!(
        voice.is_installed(&voice_dir),
        "cached Piper voice missing in {}",
        voice_dir.display()
    );
    assert!(
        transcriber.model_path().is_file(),
        "cached Whisper model missing at {}",
        transcriber.model_path().display()
    );

    let config = CallAgentConfig::new(
        "42",
        "0",
        "+14155550101",
        ModemCallDirection::Incoming,
        voice_dir.clone(),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder,
        piper.clone(),
        sink.clone(),
    );

    // -----------------------------------------------------------------------
    // Turn 1: Real Piper caller utterance -> VAD -> Whisper -> Responder
    //         (with fenced Rust block) -> prepare_spoken_text -> Piper ->
    //         16 kHz sink -> Whisper verification.
    // -----------------------------------------------------------------------
    let turn1_started = Instant::now();
    let caller_q = piper
        .synthesize(&voice_dir, &voice, "What is the build status?")
        .expect("synthesize caller question");
    let caller_q_16k = resample_pcm16_linear(
        &caller_q.pcm,
        caller_q.sample_rate_hz,
        DEFAULT_CALL_SAMPLE_RATE_HZ,
    );

    let silence = silence_frame_20ms();
    let mut turn1_result = None;
    for frame in caller_q_16k.chunks(VAD_FRAME_BYTES) {
        let event = session.feed_caller_frame(frame, 1).await.unwrap();
        if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
            turn1_result = Some(event);
            break;
        }
    }
    if turn1_result.is_none() {
        for _ in 0..(CALL_HANGOVER_FRAMES + 10) {
            let event = session.feed_caller_frame(&silence, 2).await.unwrap();
            if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
                turn1_result = Some(event);
                break;
            }
        }
    }

    let Some(CallLoopEvent::TurnCompleted {
        caller_transcript: turn1_caller_transcript,
        spoken_reply: turn1_spoken_reply,
        outbound_pcm_bytes: turn1_outbound_bytes,
        barge_in_count: turn1_barge_ins,
    }) = turn1_result
    else {
        panic!("Turn 1 did not complete after caller audio + hangover silence");
    };
    let turn1_elapsed_ms = turn1_started.elapsed().as_millis();

    assert_eq!(turn1_barge_ins, 0);
    assert_eq!(turn1_spoken_reply, "The build finished with zero errors.");
    assert!(!turn1_spoken_reply.contains("fn main"));
    assert!(turn1_outbound_bytes > 0);

    let turn1_caller_lower = turn1_caller_transcript.to_ascii_lowercase();
    assert!(
        (turn1_caller_lower.contains("build") || turn1_caller_lower.contains("built"))
            && turn1_caller_lower.contains("status"),
        "unexpected caller transcript: {turn1_caller_transcript:?}"
    );

    while session.step_outbound_frame().unwrap() != OutboundFrameResult::Idle {}
    let outbound_sink_pcm = sink.take_pcm_bytes();
    assert_eq!(outbound_sink_pcm.len(), turn1_outbound_bytes);
    let outbound_verify_transcript = transcriber
        .transcribe_16khz_pcm(&outbound_sink_pcm)
        .await
        .expect("transcribe outbound sink PCM");
    let outbound_lower = outbound_verify_transcript.to_ascii_lowercase();
    assert!(
        outbound_lower.contains("finished")
            && outbound_lower.contains("zero")
            && outbound_lower.contains("error"),
        "outbound sink audio did not round-trip cleanly: {outbound_verify_transcript:?}"
    );

    // -----------------------------------------------------------------------
    // Turn 2: Start a long second agent reply and interrupt it mid-stream with
    //         real Piper caller speech ("Cancel the deploy now.").
    // -----------------------------------------------------------------------
    let barge_started = Instant::now();
    let second_reply = session
        .start_reply_playback(
            "Deploying the production release across all three clusters now. Please hold while health checks complete across every region.",
        )
        .await
        .expect("start second reply playback");
    assert!(second_reply.outbound_pcm_bytes > VAD_FRAME_BYTES * 40);
    assert!(session.is_agent_speaking());

    let interrupt_audio = piper
        .synthesize(&voice_dir, &voice, "Cancel the deploy now.")
        .expect("synthesize caller interruption");
    let interrupt_16k = resample_pcm16_linear(
        &interrupt_audio.pcm,
        interrupt_audio.sample_rate_hz,
        DEFAULT_CALL_SAMPLE_RATE_HZ,
    );

    // Let 10 outbound frames (200 ms) stream to the sink before caller speaks.
    for _ in 0..10 {
        assert!(matches!(
            session.step_outbound_frame().unwrap(),
            OutboundFrameResult::FrameWritten { .. }
        ));
        assert_eq!(
            session.feed_caller_frame(&silence, 5).await.unwrap(),
            CallLoopEvent::Silent
        );
    }

    let mut barge_in_triggered = false;
    let mut emitted_before_barge_in = 0usize;
    let mut turn2_result = None;
    for frame in interrupt_16k.chunks(VAD_FRAME_BYTES) {
        if !barge_in_triggered {
            let _ = session.step_outbound_frame().unwrap();
        }
        let event = session.feed_caller_frame(frame, 6).await.unwrap();
        if event == CallLoopEvent::BargeInInterrupted {
            barge_in_triggered = true;
            emitted_before_barge_in = sink.total_bytes_written();
            assert!(!session.is_agent_speaking());
            assert_eq!(session.remaining_outbound_bytes(), 0);
            assert_eq!(sink.stop_count(), 1);
            assert_eq!(
                session.step_outbound_frame().unwrap(),
                OutboundFrameResult::Idle
            );
        } else if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
            turn2_result = Some(event);
            break;
        }
    }
    assert!(
        barge_in_triggered,
        "real Piper caller speech must trigger mid-playback barge-in"
    );
    assert!(
        emitted_before_barge_in > 0 && emitted_before_barge_in < second_reply.outbound_pcm_bytes,
        "expected partial outbound playback before stop: emitted={emitted_before_barge_in}, total={}",
        second_reply.outbound_pcm_bytes
    );

    if turn2_result.is_none() {
        for _ in 0..(CALL_HANGOVER_FRAMES + 10) {
            let event = session.feed_caller_frame(&silence, 7).await.unwrap();
            if matches!(event, CallLoopEvent::TurnCompleted { .. }) {
                turn2_result = Some(event);
                break;
            }
        }
    }

    let Some(CallLoopEvent::TurnCompleted {
        caller_transcript: turn2_caller_transcript,
        spoken_reply: turn2_spoken_reply,
        outbound_pcm_bytes: turn2_outbound_bytes,
        barge_in_count: turn2_barge_ins,
    }) = turn2_result
    else {
        panic!("Turn 2 did not complete after barge-in interruption + hangover silence");
    };
    let barge_elapsed_ms = barge_started.elapsed().as_millis();

    let turn2_lower = turn2_caller_transcript.to_ascii_lowercase();
    assert!(
        (turn2_lower.contains("stop") || turn2_lower.contains("cancel"))
            && turn2_lower.contains("deploy"),
        "unexpected interruption transcript: {turn2_caller_transcript:?}"
    );
    assert_eq!(turn2_spoken_reply, "Understood. The deploy is cancelled.");
    assert!(turn2_outbound_bytes > 0);
    assert_eq!(turn2_barge_ins, 1);

    let evidence = serde_json::json!({
        "status": "PASS",
        "cell": "VO-08-call-agent-loop",
        "voice_model": voice.id,
        "whisper_model": "ggml-base-q5_1.bin",
        "sample_rate_hz": DEFAULT_CALL_SAMPLE_RATE_HZ,
        "turn_1_roundtrip": {
            "caller_input_text": "What is the build status?",
            "caller_whisper_transcript": turn1_caller_transcript,
            "agent_spoken_reply": turn1_spoken_reply,
            "code_block_stripped": !turn1_spoken_reply.contains("fn main"),
            "outbound_pcm_bytes": turn1_outbound_bytes,
            "outbound_whisper_transcript": outbound_verify_transcript,
            "elapsed_ms": turn1_elapsed_ms,
        },
        "turn_2_mid_playback_barge_in": {
            "interrupted_reply_total_bytes": second_reply.outbound_pcm_bytes,
            "emitted_before_barge_in_bytes": emitted_before_barge_in,
            "dropped_outbound_bytes": second_reply.outbound_pcm_bytes - emitted_before_barge_in,
            "sink_stop_count": sink.stop_count(),
            "barge_in_count": turn2_barge_ins,
            "caller_interruption_input_text": "Cancel the deploy now.",
            "caller_interruption_whisper_transcript": turn2_caller_transcript,
            "post_barge_in_spoken_reply": turn2_spoken_reply,
            "post_barge_in_outbound_pcm_bytes": turn2_outbound_bytes,
            "elapsed_ms": barge_elapsed_ms,
        }
    });
    if let Ok(path) = std::env::var("CHARIOX_VOICE_EVIDENCE_PATH") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            let evidence_path = PathBuf::from(trimmed);
            if let Some(parent) = evidence_path.parent() {
                std::fs::create_dir_all(parent).expect("create evidence dir");
            }
            std::fs::write(
                &evidence_path,
                serde_json::to_string_pretty(&evidence).expect("serialize evidence"),
            )
            .expect("write evidence JSON");
        }
    }

    println!(
        "LIVE CALL-AGENT LOOP PASS: turn1_caller={:?} outbound_verify={:?} barge_in={}/{}B interrupt={:?}",
        evidence["turn_1_roundtrip"]["caller_whisper_transcript"],
        evidence["turn_1_roundtrip"]["outbound_whisper_transcript"],
        emitted_before_barge_in,
        second_reply.outbound_pcm_bytes,
        evidence["turn_2_mid_playback_barge_in"]["caller_interruption_whisper_transcript"],
    );
}

#[tokio::test]
async fn row1083_quiet_speakerphone_sentence_with_interword_pauses_stays_one_utterance() {
    let transcriber = Arc::new(MockTranscriber::new(&[
        "Hi, Miguel is asking if you can hear him clearly.",
    ]));
    let responder = Arc::new(MockResponder::new(&["Yes, I hear you clearly."]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 320));
    let sink = Arc::new(BufferCallAudioSink::new());

    let config = CallAgentConfig::new(
        "1083-quiet",
        "0",
        "+14155551083",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder.clone(),
        tts.clone(),
        sink,
    );

    // -62 dBFS cellular idle floor (amp ~26) so the adaptive noise floor settles realistically.
    let line_noise = speech_frame_20ms(26);
    // -42 dBFS quiet speakerphone speech (amp ~260 — well below dictation's fixed -34 dBFS gate!).
    let quiet_speech = speech_frame_20ms(260);
    assert!(
        pcm16_rms_dbfs(&quiet_speech) < -40.0,
        "test signal must be quieter than -40 dBFS (got {})",
        pcm16_rms_dbfs(&quiet_speech)
    );

    // Let adaptive noise floor settle over 1.0 s of idle line noise.
    for _ in 0..50 {
        assert_eq!(
            session.feed_caller_frame(&line_noise, 1).await.unwrap(),
            CallLoopEvent::Silent
        );
    }

    // Clause 1 (300 ms) -> 460 ms pause (23 frames, > old 300 ms hangover, < new 760 ms hangover)
    // -> Clause 2 (300 ms) -> 460 ms pause -> Clause 3 (300 ms).
    for _ in 0..15 {
        let ev = session.feed_caller_frame(&quiet_speech, 2).await.unwrap();
        assert!(!matches!(ev, CallLoopEvent::TurnCompleted { .. }));
    }
    for _ in 0..23 {
        let ev = session.feed_caller_frame(&line_noise, 3).await.unwrap();
        assert_eq!(
            ev,
            CallLoopEvent::Listening,
            "460 ms inter-word pause must NOT cut the sentence"
        );
    }
    for _ in 0..15 {
        let ev = session.feed_caller_frame(&quiet_speech, 4).await.unwrap();
        assert_eq!(ev, CallLoopEvent::Listening);
    }
    for _ in 0..23 {
        let ev = session.feed_caller_frame(&line_noise, 5).await.unwrap();
        assert_eq!(ev, CallLoopEvent::Listening);
    }
    for _ in 0..15 {
        let ev = session.feed_caller_frame(&quiet_speech, 6).await.unwrap();
        assert_eq!(ev, CallLoopEvent::Listening);
    }
    assert_eq!(
        transcriber.received_bytes().len(),
        0,
        "utterance must stay open across natural pauses"
    );

    // Trailing hangover silence closes the single intact utterance.
    let mut completed = None;
    for _ in 0..CALL_HANGOVER_FRAMES {
        let ev = session.feed_caller_frame(&line_noise, 7).await.unwrap();
        if matches!(ev, CallLoopEvent::TurnCompleted { .. }) {
            completed = Some(ev);
        }
    }
    assert!(
        matches!(completed, Some(CallLoopEvent::TurnCompleted { .. })),
        "single quiet utterance must complete after 760 ms hangover"
    );
    assert_eq!(
        transcriber.received_bytes().len(),
        1,
        "entire sentence must be sent to STT once, not fragmented"
    );
    assert_eq!(responder.seen_turns().len(), 1);
}

#[tokio::test]
async fn row1083_short_noise_burst_under_minimum_utterance_duration_is_dropped_before_stt() {
    let transcriber = Arc::new(MockTranscriber::new(&["Should never be called"]));
    let responder = Arc::new(MockResponder::new(&["Should never reply"]));
    let tts = Arc::new(MockTtsEngine::new(16_000, 320));
    let sink = Arc::new(BufferCallAudioSink::new());

    let config = CallAgentConfig::new(
        "1083-short",
        "0",
        "+14155551084",
        ModemCallDirection::Incoming,
        PathBuf::from("/unused"),
    );
    let mut session =
        CallAgentSession::new(config, transcriber.clone(), responder.clone(), tts, sink);

    let click = speech_frame_20ms(9_000);
    let silence = silence_frame_20ms();
    // 6 frames = 120 ms (>= 80 ms onset, but < 240 ms minimum utterance length).
    for _ in 0..6 {
        let _ = session.feed_caller_frame(&click, 1).await.unwrap();
    }
    let mut saw_empty = false;
    for _ in 0..CALL_HANGOVER_FRAMES {
        if session.feed_caller_frame(&silence, 2).await.unwrap() == CallLoopEvent::EmptyTranscript {
            saw_empty = true;
        }
    }
    assert!(saw_empty, "short burst must resolve to EmptyTranscript");
    assert!(
        transcriber.received_bytes().is_empty(),
        "short noise burst must be dropped BEFORE invoking Whisper"
    );
    assert!(responder.seen_turns().is_empty());
}

#[test]
fn row1083_agc_lifts_quiet_speech_without_clipping_and_leaves_loud_speech_unchanged() {
    // Zero-mean alternating AC waveforms have exact AC RMS equal to their amplitude (unlike a
    // constant DC vector, which DC-removing speech AGC intentionally does not amplify).
    let ac_wave = |amp: f32| -> Vec<f32> {
        (0..1600)
            .map(|i| if i % 2 == 0 { amp } else { -amp })
            .collect()
    };

    let mut quiet = ac_wave(0.008_f32); // ~-42 dBFS AC RMS
    let gain_db = normalize_call_pcm(&mut quiet);
    assert!(
        gain_db > 11.5 && gain_db <= 12.1,
        "expected ~+12 dB linear lift, got {gain_db}"
    );
    assert!(quiet.iter().all(|s| s.abs() <= 0.715));

    let mut loud = ac_wave(0.25_f32); // -12 dBFS AC RMS
    assert_eq!(normalize_call_pcm(&mut loud), 0.0);

    let mut near_silence = ac_wave(0.0002_f32); // -74 dBFS AC RMS
    assert_eq!(normalize_call_pcm(&mut near_silence), 0.0);

    let mut pure_dc = vec![0.008_f32; 1600]; // constant DC bias must not be amplified
    assert_eq!(normalize_call_pcm(&mut pure_dc), 0.0);
}

#[tokio::test]
async fn phone_uses_the_pinned_model_even_when_a_slower_model_is_present() {
    let dir = TestTempDir::new("row1083-model");
    std::fs::write(dir.path().join("ggml-small-q5_1.bin"), b"stub").unwrap();
    let transcriber = LocalCallTranscriber::for_phone_call(
        crate::dictation::DictationService::new(dir.path().into()),
        "owner",
    );
    assert!(transcriber.model_path().ends_with("ggml-base-q5_1.bin"));
}

#[tokio::test]
async fn row1083_call_scoped_debug_switch_writes_local_wav_only_when_enabled() {
    let dir = TestTempDir::new("row1083-debug-wav");
    let speech = speech_frame_20ms(9_000);
    let silence = silence_frame_20ms();

    // Disabled by default: nothing written even when dump_dir is populated.
    let mut cfg_off = CallAgentConfig::new(
        "1083-off",
        "0",
        "+14155551085",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    cfg_off.audio_debug = CallAudioDebugConfig {
        enabled: false,
        dump_dir: Some(dir.path().join("off-dumps")),
    };
    let mut sess_off = CallAgentSession::new(
        cfg_off,
        Arc::new(MockTranscriber::new(&["Hello there."])),
        Arc::new(MockResponder::new(&["Hi."])),
        Arc::new(MockTtsEngine::new(16_000, 320)),
        Arc::new(BufferCallAudioSink::new()),
    );
    for _ in 0..16 {
        let _ = sess_off.feed_caller_frame(&speech, 1).await.unwrap();
    }
    for _ in 0..CALL_HANGOVER_FRAMES {
        let _ = sess_off.feed_caller_frame(&silence, 2).await.unwrap();
    }
    assert!(!dir.path().join("off-dumps").exists());

    // Enabled: writes a valid 16 kHz mono WAV for that call utterance.
    let dump_dir = dir.path().join("on-dumps");
    let mut cfg_on = CallAgentConfig::new(
        "1083-on",
        "0",
        "+14155551086",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    cfg_on.audio_debug = CallAudioDebugConfig {
        enabled: true,
        dump_dir: Some(dump_dir.clone()),
    };
    let mut sess_on = CallAgentSession::new(
        cfg_on,
        Arc::new(MockTranscriber::new(&["Hello there."])),
        Arc::new(MockResponder::new(&["Hi."])),
        Arc::new(MockTtsEngine::new(16_000, 320)),
        Arc::new(BufferCallAudioSink::new()),
    );
    for _ in 0..16 {
        let _ = sess_on.feed_caller_frame(&speech, 1).await.unwrap();
    }
    for _ in 0..CALL_HANGOVER_FRAMES {
        let _ = sess_on.feed_caller_frame(&silence, 2).await.unwrap();
    }
    let wav_path = dump_dir.join("call-1083-on-u001.wav");
    let wav = std::fs::read(&wav_path).expect("debug WAV should be written when enabled");
    assert!(wav.len() > 44 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE");
}

#[tokio::test]
async fn phone_stt_overlaps_the_pause_and_discards_words_if_speech_resumes() {
    let recognizer = Arc::new(MockTranscriber {
        early: true,
        ..MockTranscriber::new(&["unfinished", "complete"])
    });
    let responder = Arc::new(MockResponder::new(&["yes"]));
    let mut session = CallAgentSession::new(
        CallAgentConfig::new(
            "7",
            "0",
            "caller",
            ModemCallDirection::Incoming,
            PathBuf::from("/unused"),
        ),
        recognizer.clone(),
        responder.clone(),
        Arc::new(MockTtsEngine::new(22050, 500)),
        Arc::new(BufferCallAudioSink::new()),
    );
    for attempt in 1..=2 {
        for _ in 0..24 {
            session
                .feed_caller_frame(&speech_frame_20ms(9000), 1)
                .await
                .unwrap();
        }
        for _ in 0..12 {
            session
                .feed_caller_frame(&silence_frame_20ms(), 1)
                .await
                .unwrap();
        }
        tokio::task::yield_now().await;
        assert_eq!(
            recognizer.received_bytes().len(),
            attempt,
            "start within 240 ms"
        );
        assert!(responder.seen_turns().is_empty());
    }
    for _ in 12..CALL_HANGOVER_FRAMES {
        session
            .feed_caller_frame(&silence_frame_20ms(), 1)
            .await
            .unwrap();
    }
    assert_eq!(recognizer.received_bytes().len(), 2);
    let turns = responder.seen_turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].caller_transcript, "complete");
}

#[tokio::test]
async fn phone_stt_caption_precedes_the_full_turn_without_prompting_the_agent() {
    use super::agent_loop::VecTranscriptObserver;
    let recognizer = Arc::new(MockTranscriber {
        early: true,
        ..MockTranscriber::new(&["a preview", "the whole turn"])
    });
    let responder = Arc::new(MockResponder::new(&["yes"]));
    let observer = Arc::new(VecTranscriptObserver::new());
    let mut session = CallAgentSession::new(
        CallAgentConfig::new(
            "7",
            "0",
            "caller",
            ModemCallDirection::Incoming,
            PathBuf::from("/unused"),
        ),
        recognizer.clone(),
        responder.clone(),
        Arc::new(MockTtsEngine::new(22050, 500)),
        Arc::new(BufferCallAudioSink::new()),
    )
    .with_transcript_observer(observer.clone());
    for _ in 0..65 {
        session
            .feed_caller_frame(&speech_frame_20ms(9000), 1)
            .await
            .unwrap();
        tokio::task::yield_now().await;
    }
    let partial = observer.events();
    assert_eq!(partial.len(), 1);
    assert!(!partial[0].is_final);
    assert_eq!(partial[0].text, "a preview");
    assert!(responder.seen_turns().is_empty());
    for _ in 0..CALL_HANGOVER_FRAMES {
        session
            .feed_caller_frame(&silence_frame_20ms(), 1)
            .await
            .unwrap();
    }
    assert_eq!(
        responder.seen_turns()[0].caller_transcript,
        "the whole turn"
    );
    assert!(recognizer.received_bytes()[1] > recognizer.received_bytes()[0]);
}
