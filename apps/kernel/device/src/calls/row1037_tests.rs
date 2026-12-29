// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1037 unit and live tests: ALSA DSP call audio bridge, warm persistent Piper worker,
//! live streaming Whisper partial transcription, sentence-chunked streaming TTS with barge-in,
//! offline 2G fallback, and real OnePlus 6 12-11 cellular call audio replay.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::piper_worker::parse_wav_pcm16;
use super::*;
use crate::dictation::streaming::{
    CALL_HANGOVER_FRAMES, CALL_MIN_SPEECH_FRAMES, MIN_PARTIAL_DELTA_BYTES, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine};

fn silence_frame_20ms() -> Vec<u8> {
    vec![0u8; VAD_FRAME_BYTES]
}

fn speech_frame_20ms(amplitude: i16) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(VAD_FRAME_BYTES);
    for idx in 0..(VAD_FRAME_BYTES / 2) {
        let sample = if idx % 2 == 0 { amplitude } else { -amplitude };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    pcm
}

struct RecordingTts {
    calls: Mutex<Vec<String>>,
    sample_rate_hz: u32,
    samples_per_call: usize,
}

impl RecordingTts {
    fn new(sample_rate_hz: u32, samples_per_call: usize) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            sample_rate_hz,
            samples_per_call,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl TtsEngine for RecordingTts {
    fn synthesize(
        &self,
        _dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.calls.lock().unwrap().push(text.to_string());
        let mut pcm = Vec::with_capacity(self.samples_per_call * 2);
        for i in 0..self.samples_per_call {
            let sample = ((i as i32 * 131) % 8000 - 4000) as i16;
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz: self.sample_rate_hz,
        })
    }

    fn release(&self) {}
}

struct ProgressiveTranscriber {
    calls: AtomicUsize,
}

impl ProgressiveTranscriber {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl CallTranscriber for ProgressiveTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let len = pcm_16khz_s16le.len();
        Box::pin(async move {
            let text = if len < MIN_PARTIAL_DELTA_BYTES * 2 {
                "Please move my"
            } else if n == 1 {
                "Please move my appointment to"
            } else {
                "Please move my appointment to Friday at ten."
            };
            Ok(text.to_string())
        })
    }
}

struct StaticResponder {
    reply: Result<String, String>,
}

impl CallAgentResponder for StaticResponder {
    fn reply(&self, _turn: CallAgentTurn) -> CallFuture<'_, String> {
        let out = self.reply.clone();
        Box::pin(async move { out.map_err(|msg| super::refuse("provider_offline", msg, true)) })
    }
}

#[test]
fn split_spoken_sentences_breaks_multi_sentence_replies_cleanly() {
    assert_eq!(
        split_spoken_sentences(
            "Hello, this is the automated assistant. They cannot take your call right now! Can I take a message?"
        ),
        vec![
            "Hello, this is the automated assistant.".to_string(),
            "They cannot take your call right now!".to_string(),
            "Can I take a message?".to_string(),
        ]
    );
    assert_eq!(
        split_spoken_sentences("One sentence without punctuation"),
        vec!["One sentence without punctuation".to_string()]
    );
    assert!(split_spoken_sentences("   ").is_empty());
}

#[test]
fn parse_wav_pcm16_extracts_rate_and_data_and_rejects_corrupt_headers() {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&44u32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&22_050u32.to_le_bytes());
    wav.extend_from_slice(&44_100u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&8u32.to_le_bytes());
    wav.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);

    let (rate, pcm) = parse_wav_pcm16(&wav).expect("valid wav");
    assert_eq!(rate, 22_050);
    assert_eq!(pcm, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(parse_wav_pcm16(b"not a wav").is_err());
}

#[tokio::test]
async fn sentence_streaming_synthesizes_first_sentence_only_and_barge_in_drops_rest() {
    let dir = TestTempDir::new("calls-r1037-sentence-stream");
    let tts = Arc::new(RecordingTts::new(16_000, 1_600)); // 100 ms = 3,200 bytes = 5 frames per sentence
    let sink = Arc::new(BufferCallAudioSink::new());
    let observer = Arc::new(VecTranscriptObserver::new());
    let transcriber = Arc::new(ProgressiveTranscriber::new());
    let responder = Arc::new(StaticResponder {
        reply: Ok("First sentence plays right away. Second sentence waits lazily. Third sentence also waits.".to_string()),
    });

    let config = CallAgentConfig::new(
        "7",
        "0",
        "+491701234567",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    let mut session =
        CallAgentSession::new(config, transcriber, responder, tts.clone(), sink.clone())
            .with_transcript_observer(observer.clone());

    let prepared = session
        .start_reply_playback(
            "First sentence plays right away. Second sentence waits lazily. Third sentence also waits.",
        )
        .await
        .expect("start reply");
    assert_eq!(
        tts.calls(),
        vec!["First sentence plays right away.".to_string()],
        "only sentence 1 must be synthesized before playback starts"
    );
    assert_eq!(session.pending_sentence_count(), 2);
    assert_eq!(prepared.outbound_pcm_bytes, 3_200);

    // Stream 2 frames of sentence 1, then interrupt with caller speech.
    for _ in 0..2 {
        assert!(matches!(
            session.step_outbound_streaming().await.unwrap(),
            OutboundFrameResult::FrameWritten { .. }
        ));
    }
    let speech = speech_frame_20ms(10_000);
    let mut interrupted = false;
    for _ in 0..CALL_MIN_SPEECH_FRAMES {
        if session.feed_caller_frame(&speech, 2).await.unwrap() == CallLoopEvent::BargeInInterrupted
        {
            interrupted = true;
            break;
        }
    }
    assert!(interrupted);
    assert_eq!(sink.stop_count(), 1);
    assert_eq!(session.pending_sentence_count(), 0);
    assert!(!session.is_agent_speaking());
    // Sentences 2 and 3 must NEVER have been synthesized.
    assert_eq!(tts.calls().len(), 1);

    // Without barge-in, step_outbound_streaming synthesizes and emits all sentences in order.
    session
        .start_reply_playback("Sentence A. Sentence B.")
        .await
        .unwrap();
    let mut total_written = 0usize;
    while let OutboundFrameResult::FrameWritten { bytes_written, .. } =
        session.step_outbound_streaming().await.unwrap()
    {
        total_written += bytes_written;
    }
    assert_eq!(total_written, 6_400);
    assert_eq!(
        tts.calls(),
        vec![
            "First sentence plays right away.".to_string(),
            "Sentence A.".to_string(),
            "Sentence B.".to_string(),
        ]
    );
    assert!(observer
        .events()
        .iter()
        .any(|e| e.speaker == CallTranscriptSpeaker::Agent && e.is_final));
}

#[tokio::test]
async fn streaming_partials_and_offline_fallback_work_through_duplex_runner() {
    let dir = TestTempDir::new("calls-r1037-partials-offline");
    let tts = Arc::new(RecordingTts::new(16_000, 1_600));
    let sink = Arc::new(BufferCallAudioSink::new());
    let observer = Arc::new(VecTranscriptObserver::new());
    let transcriber = Arc::new(ProgressiveTranscriber::new());
    let responder = Arc::new(StaticResponder {
        reply: Err("2G packet data detached; no route to host".to_string()),
    });

    let mut config = CallAgentConfig::new(
        "9",
        "0",
        "+491701234567",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    config.streaming_partials = true;
    config.offline_fallback_reply = Some(DEFAULT_OFFLINE_FALLBACK_REPLY.to_string());

    let mut session =
        CallAgentSession::new(config, transcriber, responder, tts.clone(), sink.clone())
            .with_transcript_observer(observer.clone());

    // Build 1.2 s of caller speech (60 frames = 38,400 bytes >= 2 * MIN_PARTIAL_DELTA_BYTES)
    // followed by hangover silence so partials fire mid-utterance and the turn finishes.
    let speech = speech_frame_20ms(9_000);
    let silence = silence_frame_20ms();
    let mut rx_pcm = Vec::new();
    for _ in 0..60 {
        rx_pcm.extend_from_slice(&speech);
    }
    for _ in 0..(CALL_HANGOVER_FRAMES + 5) {
        rx_pcm.extend_from_slice(&silence);
    }

    let mut capture = SliceCallAudioCapture::new(rx_pcm);
    let cancel = AtomicBool::new(false);
    let summary = run_call_voice_duplex(
        &mut session,
        &mut capture,
        &cancel,
        None,
        &mut ResponderOnly,
    )
    .await
    .expect("duplex run");

    assert_eq!(summary.turns_completed, 1);
    assert_eq!(capture.stop_count(), 1);
    assert!(summary.outbound_bytes_written > 0);

    let events = observer.events();
    let partials: Vec<_> = events
        .iter()
        .filter(|e| e.speaker == CallTranscriptSpeaker::Caller && !e.is_final)
        .collect();
    let finals: Vec<_> = events
        .iter()
        .filter(|e| e.speaker == CallTranscriptSpeaker::Caller && e.is_final)
        .collect();
    let agent_events: Vec<_> = events
        .iter()
        .filter(|e| e.speaker == CallTranscriptSpeaker::Agent && e.is_final)
        .collect();

    assert!(
        partials.len() >= 2,
        "expected >=2 live streaming partials during 1.2 s caller speech, got {partials:?}"
    );
    assert_eq!(finals.len(), 1);
    assert_eq!(agent_events.len(), 1);
    assert_eq!(agent_events[0].text, DEFAULT_OFFLINE_FALLBACK_REPLY);
}

#[cfg(unix)]
#[test]
fn alsa_call_streams_open_on_the_pcms_of_the_dsp_bridge_handle_and_stop_cleanly() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestTempDir::new("calls-r1037-alsa-streams");
    let log_path = dir.path().join("alsa.log");
    let playback_dump = dir.path().join("played.pcm");

    let arecord = dir.path().join("fake-arecord.sh");
    std::fs::write(
        &arecord,
        format!(
            "#!/bin/sh\necho \"arecord $*\" >> \"{}\"\nhead -c 1280 /dev/zero\n",
            log_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();

    let aplay = dir.path().join("fake-aplay.sh");
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\necho \"aplay $*\" >> \"{}\"\ncat >> \"{}\"\n",
            log_path.display(),
            playback_dump.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    // The handle a DspCallBridge returns once it holds the call's audio path.
    let handle = BridgeHandle {
        call_id: "4".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );

    // Capture 2 frames (1280 bytes) from fake arecord and stop cleanly.
    let mut capture = streams.open_capture(&handle).expect("open capture");
    let mut frame = vec![0u8; VAD_FRAME_BYTES];
    assert_eq!(
        capture.read_16khz_frame(&mut frame).unwrap(),
        VAD_FRAME_BYTES
    );
    assert_eq!(
        capture.read_16khz_frame(&mut frame).unwrap(),
        VAD_FRAME_BYTES
    );
    capture.stop_capture().unwrap();

    // Stream PCM to fake aplay, stop (barge-in), and start a fresh utterance cleanly.
    // Each playback is stopped once its aplay has started (stop kills it, maybe before its first line).
    let aplay_started = |count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            if log.matches("aplay -D hw:0,3 ").count() >= count {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    };
    let sink = streams.open_sink(&handle).expect("open sink");
    let chunk = speech_frame_20ms(4_000);
    sink.write_16khz_pcm(&chunk).unwrap();
    assert!(aplay_started(1), "first playback on hw:0,3");
    sink.stop_playback().unwrap();
    sink.write_16khz_pcm(&chunk).unwrap();
    assert!(aplay_started(2), "a fresh playback after the barge-in stop");
    sink.stop_playback().unwrap();

    let log = std::fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("arecord -D hw:0,5 "), "{log}");
    assert!(!log.contains("amixer"), "the streams never touch the mixer");
}

/// Row 1334: `arecord` and `aplay` must request low-latency 20 ms ALSA periods (plus an 80 ms
/// capture ring and 40 ms playback start delay within the 60 ms pacer pre-fill) so hardware
/// buffering does not add ~125 ms capture batching or 100 ms start-threshold hold.
#[test]
fn row_1334_alsa_capture_and_playback_pass_low_latency_period_and_start_delay() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("row1334-alsa-low-latency");
    let log_path = dir.path().join("alsa.log");
    let arecord = dir.path().join("fake-arecord.sh");
    std::fs::write(
        &arecord,
        format!(
            "#!/bin/sh\necho \"arecord $*\" >> \"{}\"\nhead -c 640 /dev/zero\n",
            log_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();

    let aplay = dir.path().join("fake-aplay.sh");
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\necho \"aplay $*\" >> \"{}\"\ncat >/dev/null\n",
            log_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "1334".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );

    let mut capture = streams.open_capture(&handle).expect("open capture");
    let mut frame = vec![0u8; VAD_FRAME_BYTES];
    assert_eq!(
        capture.read_16khz_frame(&mut frame).unwrap(),
        VAD_FRAME_BYTES
    );
    capture.stop_capture().unwrap();

    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&speech_frame_20ms(4_000)).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("aplay -D hw:0,3 ") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    sink.stop_playback().unwrap();

    let log = std::fs::read_to_string(&log_path).unwrap();
    let arecord_line = log
        .lines()
        .find(|line| line.starts_with("arecord "))
        .expect("arecord command logged");
    assert!(
        arecord_line.contains("--period-time=20000")
            && arecord_line.contains("--buffer-time=80000"),
        "arecord must configure 20 ms period / 80 ms buffer: {arecord_line}"
    );

    let aplay_line = log
        .lines()
        .find(|line| line.starts_with("aplay "))
        .expect("aplay command logged");
    assert!(
        aplay_line.contains("--period-time=20000")
            && aplay_line.contains("--buffer-time=240000")
            && aplay_line.contains("--start-delay=120000"),
        "aplay must configure 20 ms period / 240 ms buffer / 120 ms start delay: {aplay_line}"
    );
    assert_eq!(sink.spawn_count(), 1);
}

#[ignore = "uses real Piper, Whisper, and OnePlus 6 12-11 cellular call WAVs"]
#[tokio::test]
async fn live_row1037_real_oneplus6_call_audio_streaming_and_echo_gate() {
    let cache_root = std::env::var("CHARIOX_VOICE_LIVE_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/root/.chariox/dev/voice/live-cache"));
    let voice_dir = cache_root.join("voice");
    let dictation_dir = cache_root.join("dictation");
    let evidence_dir = PathBuf::from("/root/.codex/evidence/phone2/r1/call-test-20261211T075059Z");
    let downlink_wav = evidence_dir.join("a2-downlink-caller-voice.wav");
    let listen_wav = evidence_dir.join("a2-caller-voice-listen-window.wav");

    assert!(downlink_wav.is_file(), "missing {}", downlink_wav.display());
    assert!(listen_wav.is_file(), "missing {}", listen_wav.display());

    let (downlink_rate, downlink_pcm) =
        parse_wav_pcm16(&std::fs::read(&downlink_wav).expect("read downlink wav"))
            .expect("parse downlink wav");
    let (listen_rate, listen_pcm) =
        parse_wav_pcm16(&std::fs::read(&listen_wav).expect("read listen wav"))
            .expect("parse listen wav");
    assert_eq!(downlink_rate, 16_000);
    assert_eq!(listen_rate, 16_000);

    // 1. Warm PersistentPiperEngine: verify multi-sentence synthesis + zero warm crash.
    let piper = Arc::new(PersistentPiperEngine::new());
    let transcriber = Arc::new(LocalCallTranscriber::for_phone_call(
        crate::dictation::DictationService::new(dictation_dir.clone()),
        "owner",
    ));
    let responder = Arc::new(StaticResponder {
        reply: Ok(
            "Thank you for counting to ten. I have recorded your message for the owner."
                .to_string(),
        ),
    });
    let sink = Arc::new(BufferCallAudioSink::new());
    let observer = Arc::new(VecTranscriptObserver::new());

    let mut config = CallAgentConfig::new(
        "1037",
        "0",
        "+491701234567",
        ModemCallDirection::Incoming,
        voice_dir.clone(),
    );
    config.streaming_partials = true;
    let mut session = CallAgentSession::new(
        config,
        transcriber.clone(),
        responder,
        piper.clone(),
        sink.clone(),
    )
    .with_transcript_observer(observer.clone());

    // 2. Echo-gate check on real 12-11 OnePlus 6 downlink during prompt playback (1.2s..19.5s).
    // Start a real Piper reply and stream the 18 s real downlink capture while agent speaks.
    let prepared = session
        .start_reply_playback(
            "Hello, this is the automated assistant of the person you called. They cannot take your call right now.",
        )
        .await
        .expect("warm piper start");
    assert!(prepared.outbound_pcm_bytes > 32_000);

    // Real 12-11 downlink slice from 1.2 s to 19.0 s (prompt playing, caller quiet).
    let echo_start = (16_000 * 2 * 12) / 10;
    let echo_end = (16_000 * 2 * 190) / 10;
    let echo_slice = &downlink_pcm[echo_start..echo_end.min(downlink_pcm.len())];
    let (frames, _) = echo_slice.as_chunks::<VAD_FRAME_BYTES>();
    for frame in frames {
        let _ = session.step_outbound_streaming().await.unwrap();
        let ev = session.feed_caller_frame(frame, 10).await.unwrap();
        assert_ne!(
            ev,
            CallLoopEvent::BargeInInterrupted,
            "real 12-11 line echo must NOT falsely trigger barge-in"
        );
    }
    assert_eq!(session.barge_in_count(), 0);
    // Finish draining any remaining greeting audio before the listen window.
    while session.step_outbound_streaming().await.unwrap() != OutboundFrameResult::Idle {}

    // 3. Real 12-11 caller voice (first 5.5 s where caller counts 1..10) + silence tail.
    let count_slice = &listen_pcm[..(16_000 * 2 * 55 / 10).min(listen_pcm.len())];
    let mut turn_pcm = count_slice.to_vec();
    for _ in 0..(CALL_HANGOVER_FRAMES + 5) {
        turn_pcm.extend_from_slice(&silence_frame_20ms());
    }
    let mut capture = SliceCallAudioCapture::new(turn_pcm);
    let cancel = AtomicBool::new(false);
    let summary = run_call_voice_duplex(
        &mut session,
        &mut capture,
        &cancel,
        None,
        &mut ResponderOnly,
    )
    .await
    .expect("duplex on real caller audio");
    assert_eq!(summary.turns_completed, 1);

    let events = observer.events();
    let caller_partials: Vec<_> = events
        .iter()
        .filter(|e| e.speaker == CallTranscriptSpeaker::Caller && !e.is_final)
        .collect();
    let caller_final = events
        .iter()
        .find(|e| e.speaker == CallTranscriptSpeaker::Caller && e.is_final)
        .expect("final caller transcript");
    assert!(
        !caller_partials.is_empty(),
        "expected live partial transcripts while caller counted 1..10"
    );
    let lower = caller_final.text.to_ascii_lowercase();
    let matched_digits = [
        ("1", "one"),
        ("2", "two"),
        ("3", "three"),
        ("4", "four"),
        ("5", "five"),
        ("6", "six"),
        ("7", "seven"),
        ("8", "eight"),
        ("9", "nine"),
        ("10", "ten"),
    ]
    .iter()
    .filter(|(d, w)| lower.contains(d) || lower.contains(w))
    .count();
    assert!(
        matched_digits >= 8,
        "expected Whisper base to recognize counted digits in real 12-11 2G audio, got {:?} ({matched_digits}/10)",
        caller_final.text
    );

    // 4. Verify warm Piper natural voice output by transcribing the synthesized reply back with Whisper.
    let agent_pcm = sink.pcm_bytes();
    assert!(agent_pcm.len() > 32_000);
    let verify_tail = &agent_pcm[agent_pcm.len().saturating_sub(16_000 * 2 * 6)..];
    let verify_text = transcriber
        .transcribe_16khz_pcm(verify_tail)
        .await
        .expect("whisper verify piper reply");
    assert!(
        verify_text.to_ascii_lowercase().contains("message")
            || verify_text.to_ascii_lowercase().contains("owner")
            || verify_text.to_ascii_lowercase().contains("counting"),
        "expected Piper reply audio to transcribe cleanly, got {verify_text:?}"
    );

    piper.release();
    eprintln!(
        "LIVE_ROW1037_OK echo_false_barge_ins=0 partials={} caller_final={:?} digits={}/10 agent_verify={:?}",
        caller_partials.len(),
        caller_final.text,
        matched_digits,
        verify_text
    );
}

struct FailingSink {
    fail_after_writes: usize,
    writes: AtomicUsize,
    stops: AtomicUsize,
}

impl FailingSink {
    fn new(fail_after_writes: usize) -> Self {
        Self {
            fail_after_writes,
            writes: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
        }
    }

    fn stop_count(&self) -> usize {
        self.stops.load(Ordering::Acquire)
    }
}

impl CallAudioSink for FailingSink {
    fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        let count = self.writes.fetch_add(1, Ordering::AcqRel);
        if count >= self.fail_after_writes {
            return Err(refuse(
                "calls_sink_write_failed",
                "simulated aplay error",
                false,
            ));
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

struct CountingStopCapture {
    inner: SliceCallAudioCapture,
    stops: Arc<AtomicUsize>,
}

impl CallAudioCapture for CountingStopCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        self.inner.read_16khz_frame(buf)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        self.inner.stop_capture()
    }
}

struct FixedTranscriber(&'static str);

impl CallTranscriber for FixedTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        let text = self.0.to_string();
        Box::pin(async move { Ok(text) })
    }
}

#[tokio::test]
async fn duplex_driver_tears_down_capture_and_playback_on_error_exit() {
    let dir = TestTempDir::new("chariox-r1037-err-teardown");
    let tts = Arc::new(RecordingTts::new(16_000, 3200));
    let sink = Arc::new(FailingSink::new(1));
    let mut session = CallAgentSession::new(
        CallAgentConfig::new(
            "11",
            "0",
            "+14155550199",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("ignored")),
        Arc::new(StaticResponder {
            reply: Ok("ignored".to_string()),
        }),
        tts,
        sink.clone(),
    );

    let mut pcm = Vec::new();
    for _ in 0..10 {
        pcm.extend_from_slice(&silence_frame_20ms());
    }
    let stops = Arc::new(AtomicUsize::new(0));
    let mut capture = CountingStopCapture {
        inner: SliceCallAudioCapture::new(pcm),
        stops: stops.clone(),
    };
    let cancel = AtomicBool::new(false);

    let err = run_call_voice_duplex(
        &mut session,
        &mut capture,
        &cancel,
        Some("Hello there."),
        &mut ResponderOnly,
    )
    .await
    .expect_err("expected simulated sink write failure");
    assert!(err.to_string().contains("simulated aplay error"));
    assert!(
        stops.load(Ordering::Acquire) >= 1,
        "capture.stop_capture() must run on error exit"
    );
    assert!(
        sink.stop_count() >= 1,
        "sink.stop_playback() must run on error exit"
    );
}

struct SlowTts {
    delay: std::time::Duration,
    calls: Mutex<Vec<String>>,
}

impl TtsEngine for SlowTts {
    fn synthesize(
        &self,
        _dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.calls.lock().unwrap().push(text.to_string());
        std::thread::sleep(self.delay);
        // 400 ms of 16 kHz audio (20 frames)
        Ok(SynthesizedAudio {
            pcm: vec![120u8; 16_000 * 2 * 4 / 10],
            sample_rate_hz: 16_000,
        })
    }

    fn release(&self) {}
}

struct PacedChannelCapture {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    stops: Arc<AtomicUsize>,
}

impl CallAudioCapture for PacedChannelCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        match self.rx.recv() {
            Ok(frame) => {
                let len = frame.len().min(buf.len());
                buf[..len].copy_from_slice(&frame[..len]);
                Ok(len)
            }
            Err(_) => Ok(0),
        }
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

#[test]
fn caller_can_interrupt_while_the_last_sentence_is_still_being_synthesized() {
    let dir = TestTempDir::new("chariox-r1037-sentence-gap");
    let sink = Arc::new(BufferCallAudioSink::new());
    let mut session = CallAgentSession::new(
        CallAgentConfig::new(
            "12",
            "0",
            "+14155550199",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("stop")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        Arc::new(RecordingTts::new(16000, 320)),
        sink.clone(),
    );
    session.enqueue_outbound_pcm(silence_frame_20ms());
    session.step_outbound_frame().unwrap();
    assert!(!session.has_outbound_pcm());
    session.update_speaking(true);
    for _ in 0..CALL_MIN_SPEECH_FRAMES {
        session.ingest_frame(&speech_frame_20ms(6000), 1).unwrap();
    }
    assert_eq!(session.barge_in_count(), 1);
    assert_eq!(sink.stop_count(), 1);
    assert!(!session.is_agent_speaking());
}

#[tokio::test]
async fn concurrent_duplex_driver_keeps_audio_moving_and_barges_in_during_slow_inference() {
    let dir = TestTempDir::new("chariox-r1037-concurrent");
    let slow_tts = Arc::new(SlowTts {
        delay: std::time::Duration::from_millis(300),
        calls: Mutex::new(Vec::new()),
    });
    let sink = Arc::new(BufferCallAudioSink::new());
    let mut cfg = CallAgentConfig::new(
        "12",
        "0",
        "+14155550199",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    cfg.streaming_partials = true;
    let session = CallAgentSession::new(
        cfg,
        Arc::new(FixedTranscriber("stop right now")),
        Arc::new(StaticResponder {
            reply: Ok("Stopping.".to_string()),
        }),
        slow_tts.clone(),
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture_stops = Arc::new(AtomicUsize::new(0));
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: capture_stops.clone(),
    });
    let cancel = Arc::new(AtomicBool::new(false));

    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Sentence one plays now. Sentence two takes 300ms to synthesize. Sentence three never runs.".to_string()),
    ));

    // Wait until sentence 1 finishes synthesis and begins writing frames (while sentence 2 is
    // synthesizing concurrently in the background for 300 ms).
    let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.pcm_bytes().is_empty() && std::time::Instant::now() < wait_deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let bytes_before = sink.pcm_bytes().len();
    assert!(bytes_before > 0, "sentence 1 must start streaming");

    // Send 3 paced silence frames while sentence 2 is mid-synthesis (300 ms) and confirm playback
    // keeps advancing without stalling on TTS inference.
    for _ in 0..3 {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let bytes_during_tts = sink.pcm_bytes().len();
    assert!(
        bytes_during_tts > bytes_before,
        "playback must keep advancing while background TTS synthesizes next sentence"
    );

    // Inject caller barge-in speech and assert playback halts promptly (<150 ms, well under the
    // 300 ms inference delay).
    let barge_start = std::time::Instant::now();
    for _ in 0..CALL_MIN_SPEECH_FRAMES {
        let _ = tx.send(speech_frame_20ms(6000));
    }
    while sink.stop_count() == 0 && barge_start.elapsed() < std::time::Duration::from_secs(2) {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let barge_latency = barge_start.elapsed();
    assert!(sink.stop_count() >= 1, "barge-in must call stop_playback");
    assert!(
        barge_latency < std::time::Duration::from_millis(150),
        "barge-in latency {barge_latency:?} must stay well below 300ms inference duration"
    );

    cancel.store(true, Ordering::Release);

    drop(tx);
    let summary = driver.await.unwrap().expect("clean cancel");
    assert!(summary.cancelled);
    assert_eq!(summary.barge_in_count, 1);
    assert!(capture_stops.load(Ordering::Acquire) >= 1);
    let synthesized_sentences = slow_tts.calls.lock().unwrap().clone();
    assert!(
        !synthesized_sentences
            .iter()
            .any(|s| s.contains("Sentence three")),
        "barge-in must prevent unsynthesized sentence three from running: {synthesized_sentences:?}"
    );
}

#[tokio::test]
async fn row1335_cascade_pacing_prefills_catches_up_after_tick_delay_and_logs_calls_audio() {
    use std::sync::atomic::AtomicU64;

    struct DelayedSink {
        writes: Mutex<Vec<std::time::Instant>>,
        stall_on_write: usize,
        stall: std::time::Duration,
        fake_sink_underruns: AtomicU64,
    }

    impl CallAudioSink for DelayedSink {
        fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            let index = {
                let mut writes = self.writes.lock().unwrap();
                writes.push(std::time::Instant::now());
                writes.len()
            };
            if index == self.stall_on_write {
                std::thread::sleep(self.stall);
            }
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }

        fn underrun_count(&self) -> u64 {
            self.fake_sink_underruns.load(Ordering::Relaxed)
        }
    }

    let logs = crate::logging::capture::start();
    let dir = TestTempDir::new("chariox-r1335-pacing");
    let sink = Arc::new(DelayedSink {
        writes: Mutex::new(Vec::new()),
        stall_on_write: 4,
        stall: std::time::Duration::from_millis(55),
        fake_sink_underruns: AtomicU64::new(1),
    });
    // 15 frames = 300 ms at 16 kHz mono (4,800 samples).
    let tts = Arc::new(RecordingTts::new(16_000, 4_800));
    let call_id = "call-row1335-pacing";
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            call_id,
            "0",
            "+14155550199",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Testing wall clock pacing.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.writes.lock().unwrap().len() < 15 && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    drop(tx);
    cancel.store(true, Ordering::Release);
    let _summary = driver.await.unwrap().expect("driver exits cleanly");

    let writes = sink.writes.lock().unwrap().clone();
    assert_eq!(writes.len(), 15, "all 15 frames must be written");

    // Pre-fill lead: the first 3 frames (60 ms) are written together on the opening tick.
    let prefill_span = writes[2].saturating_duration_since(writes[0]);
    assert!(
        prefill_span < std::time::Duration::from_millis(15),
        "first 3 frames must pre-fill immediately, got span {prefill_span:?}"
    );

    // Catch-up: after the 55 ms stall inside write #4 (index 3), write #5 (index 4) and
    // write #6 (index 5) must be emitted together in the same catch-up tick.
    let catchup_span = writes[5].saturating_duration_since(writes[4]);
    assert!(
        catchup_span < std::time::Duration::from_millis(10),
        "tick after 55 ms stall must catch up >=2 frames together, got {catchup_span:?}"
    );

    // Per-call structured summary under `calls.audio`.
    let audio_logs: Vec<String> = logs
        .records()
        .into_iter()
        .filter(|record| record.starts_with("calls.audio ") && record.contains(call_id))
        .collect();
    assert_eq!(audio_logs.len(), 1, "{audio_logs:?}");
    let line = &audio_logs[0];
    assert!(line.contains("\"mode\":\"cascade\""), "{line}");
    assert!(line.contains("\"frames_written\":15"), "{line}");
    assert!(line.contains("\"sink_underruns\":1"), "{line}");
    assert!(line.contains("\"pacer_underruns\":"), "{line}");
    assert!(
        !line.contains("\"late_ticks\":0"),
        "expected >=1 late tick: {line}"
    );
    assert!(
        !line.contains("\"max_tick_lag_ms\":0"),
        "expected non-zero lag: {line}"
    );
}

#[test]
fn row1335_alsa_sink_counts_aplay_stderr_underruns() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestTempDir::new("chariox-r1335-alsa-xrun");
    let arecord = dir.path().join("fake-arecord");
    let aplay = dir.path().join("fake-aplay");
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        &aplay,
        "#!/bin/sh\n\
         echo \"Playing raw data 'stdin' : Signed 16 bit Little Endian, Rate 16000 Hz, Mono\" >&2\n\
         echo \"underrun!!! (at least 18.421 ms long)\" >&2\n\
         echo \"underrun!!! (at least 24.100 ms long)\" >&2\n\
         cat >/dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "r1335-xrun".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&speech_frame_20ms(4_000)).unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.underrun_count() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    sink.stop_playback().unwrap();
    assert_eq!(
        sink.underrun_count(),
        2,
        "AlsaCallAudioSink must count underrun lines printed on aplay stderr"
    );
}

#[test]
fn alsa_sink_finish_turn_playback_drains_stdin_cleanly_without_killing_tail() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("calls-alsa-finish-turn");
    let drained_path = dir.path().join("drained.raw");
    let arecord = dir.path().join("fake-arecord.sh");
    let aplay = dir.path().join("fake-aplay.sh");
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\ncat > \"{}\"\necho DONE >> \"{}\"\n",
            drained_path.display(),
            dir.path().join("done.flag").display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "turn-drain".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    let frame = speech_frame_20ms(4_000);
    sink.write_16khz_pcm(&frame).unwrap();
    sink.write_16khz_pcm(&frame).unwrap();
    sink.finish_turn_playback().unwrap();

    let done_flag = dir.path().join("done.flag");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !done_flag.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        done_flag.exists(),
        "finish_turn_playback must let aplay drain stdin and exit cleanly"
    );
    assert_eq!(std::fs::read(&drained_path).unwrap().len(), frame.len() * 2);
}

#[test]
fn alsa_sink_barge_in_cuts_off_turn_end_drain_immediately() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("calls-alsa-bargein-drain");
    let arecord = dir.path().join("fake-arecord.sh");
    let aplay = dir.path().join("fake-aplay.sh");
    let draining_flag = dir.path().join("draining.flag");
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\ncat >/dev/null\necho DRAINING > \"{}\"\nsleep 5\n",
            draining_flag.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "bargein-drain".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&speech_frame_20ms(4_000)).unwrap();
    sink.finish_turn_playback().unwrap();

    let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !draining_flag.exists() && std::time::Instant::now() < wait_deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        draining_flag.exists(),
        "fake aplay must enter post-EOF drain before barge-in"
    );

    let start = std::time::Instant::now();
    sink.stop_playback().unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "barge-in during turn-end drain must terminate aplay within 300 ms, took {elapsed:?}"
    );
}

#[test]
fn alsa_sink_stop_playback_does_not_deadlock_when_write_queue_is_full() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("calls-alsa-full-queue");
    let arecord = dir.path().join("fake-arecord.sh");
    let aplay = dir.path().join("fake-aplay.sh");
    let started_flag = dir.path().join("started.flag");
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    // Simulate a momentarily slow aplay consumer so >48 writes pile up in the queue,
    // then confirm stop_playback() never blocks waiting for write slots.
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\necho STARTED > \"{}\"\nwhile dd bs=640 count=1 >/dev/null 2>&1; do sleep 0.05; done\n",
            started_flag.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "full-queue".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    let frame = speech_frame_20ms(4_000);
    for _ in 0..80 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    let start = std::time::Instant::now();
    sink.stop_playback().unwrap();
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "stop_playback must never deadlock when the write queue is full"
    );
}

#[tokio::test]
async fn row1335_cascade_multi_sentence_reply_does_not_reprefill_at_sentence_boundaries() {
    struct TimestampSink {
        writes: Mutex<Vec<std::time::Instant>>,
    }

    impl CallAudioSink for TimestampSink {
        fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.writes.lock().unwrap().push(std::time::Instant::now());
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let dir = TestTempDir::new("chariox-r1335-multisentence");
    let sink = Arc::new(TimestampSink {
        writes: Mutex::new(Vec::new()),
    });
    // 5 frames (100 ms) per sentence × 4 sentences = 20 frames (400 ms).
    let tts = Arc::new(RecordingTts::new(16_000, 1_600));
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            "call-row1335-multisentence",
            "0",
            "+14155550199",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Sentence one. Sentence two. Sentence three. Sentence four.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while sink.writes.lock().unwrap().len() < 20 && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    drop(tx);
    cancel.store(true, Ordering::Release);
    let _summary = driver.await.unwrap().expect("driver exits cleanly");

    let writes = sink.writes.lock().unwrap().clone();
    assert_eq!(writes.len(), 20, "all 4 sentences (20 frames) must play");

    // Only the opening tick pre-fills `PLAYBACK_PREFILL_FRAMES` (8 frames = 160 ms lead).
    // Subsequent sentence boundaries must keep steady 20 ms pacing instead of resetting and
    // re-prefilling, so the remaining 12 frames of a 400 ms (20-frame) reply span ~240 ms.
    let prefill = super::playback_pacer::PLAYBACK_PREFILL_FRAMES;
    let total_span = writes[19].saturating_duration_since(writes[0]);
    assert!(
        total_span >= std::time::Duration::from_millis(200),
        "400 ms multi-sentence reply with 160 ms initial lead should span >=200 ms, got {total_span:?}"
    );
    for idx in prefill..=17 {
        let burst_span = writes[idx + 2].saturating_duration_since(writes[idx]);
        assert!(
            burst_span >= std::time::Duration::from_millis(15),
            "unexpected re-prefill burst at frame {idx}: span={burst_span:?}"
        );
    }
}

#[tokio::test]
async fn cascade_opening_greeting_is_not_aborted_by_caller_speech_before_first_audio_frame() {
    struct DelayedGreetingTts {
        delay: std::time::Duration,
        sample_rate_hz: u32,
        samples: usize,
    }

    impl TtsEngine for DelayedGreetingTts {
        fn synthesize(
            &self,
            _voice_dir: &std::path::Path,
            _voice: &crate::voice::catalog::VoiceSpec,
            _text: &str,
        ) -> Result<crate::voice::engine::SynthesizedAudio, DaemonError> {
            std::thread::sleep(self.delay);
            Ok(crate::voice::engine::SynthesizedAudio {
                pcm: vec![0x22; self.samples * 2],
                sample_rate_hz: self.sample_rate_hz,
            })
        }

        fn release(&self) {}
    }

    struct CountingSink {
        bytes: AtomicUsize,
    }

    impl CallAudioSink for CountingSink {
        fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.bytes
                .fetch_add(pcm_16khz_s16le.len(), Ordering::SeqCst);
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let dir = TestTempDir::new("chariox-cascade-opening-greeting-protected");
    let sink = Arc::new(CountingSink {
        bytes: AtomicUsize::new(0),
    });
    // 120 ms synthesis delay + 10 frames (200 ms) of opening disclosure audio.
    let tts = Arc::new(DelayedGreetingTts {
        delay: std::time::Duration::from_millis(120),
        sample_rate_hz: 16_000,
        samples: 3_200,
    });
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            "call-opening-protected",
            "0",
            "+14155550188",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("Hello?")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Hello, this is the automated assistant.".to_string()),
    ));

    // Caller says "Hello?" immediately while Piper is still synthesizing frame 0.
    // This must NOT abort the opening greeting into 0-frame dead silence.
    for _ in 0..4 {
        let _ = tx.send(speech_frame_20ms(4_500));
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.bytes.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(
        sink.bytes.load(Ordering::SeqCst) > 0,
        "opening greeting must play audio instead of being aborted before frame 0"
    );

    drop(tx);
    cancel.store(true, Ordering::Release);
    let summary = driver.await.unwrap().expect("driver exits cleanly");
    assert!(
        summary.outbound_bytes_written > 0,
        "opening greeting must write outbound PCM bytes: {summary:?}"
    );
    assert_eq!(
        summary.barge_in_count, 0,
        "speech before first greeting frame must not count as barge-in abort"
    );
}

#[tokio::test]
async fn cascade_two_sentence_reply_finishes_playback_once_after_both_sentences() {
    struct SecondSentenceDelayedTts {
        calls: AtomicUsize,
        second_delay: std::time::Duration,
        sample_rate_hz: u32,
        samples: usize,
    }

    impl TtsEngine for SecondSentenceDelayedTts {
        fn synthesize(
            &self,
            _voice_dir: &std::path::Path,
            _voice: &crate::voice::catalog::VoiceSpec,
            _text: &str,
        ) -> Result<crate::voice::engine::SynthesizedAudio, DaemonError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                // Keep sentence 2 in flight past sentence 1's drain so `pending_outbound_sentences`
                // is empty while `has_tts` is still true.
                std::thread::sleep(self.second_delay);
            }
            Ok(crate::voice::engine::SynthesizedAudio {
                pcm: vec![0x33; self.samples * 2],
                sample_rate_hz: self.sample_rate_hz,
            })
        }

        fn release(&self) {}
    }

    struct FinishRecordingSink {
        frames_written: AtomicUsize,
        finish_at_frames: Mutex<Vec<usize>>,
    }

    impl CallAudioSink for FinishRecordingSink {
        fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.frames_written.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn finish_turn_playback(&self) -> Result<(), DaemonError> {
            let written = self.frames_written.load(Ordering::SeqCst);
            self.finish_at_frames.lock().unwrap().push(written);
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let dir = TestTempDir::new("chariox-cascade-two-sentence-single-finish");
    let sink = Arc::new(FinishRecordingSink {
        frames_written: AtomicUsize::new(0),
        finish_at_frames: Mutex::new(Vec::new()),
    });
    // 5 frames (100 ms) per sentence × 2 sentences = 10 frames total.
    let tts = Arc::new(SecondSentenceDelayedTts {
        calls: AtomicUsize::new(0),
        second_delay: std::time::Duration::from_millis(160),
        sample_rate_hz: 16_000,
        samples: 1_600,
    });
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            "call-two-sentence-finish",
            "0",
            "+14155550177",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("First sentence. Second sentence.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while sink.finish_at_frames.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    // Feed a few extra idle ticks to verify no duplicate finish fires after the reply ends.
    for _ in 0..4 {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    drop(tx);
    cancel.store(true, Ordering::Release);
    let _summary = driver.await.unwrap().expect("driver exits cleanly");

    let finishes = sink.finish_at_frames.lock().unwrap().clone();
    assert_eq!(
        finishes,
        vec![10],
        "finish_turn_playback must fire exactly once after all 10 frames of both sentences, got {finishes:?}"
    );
}

/// Row 1245: `AlsaCallAudioSink::warm_playback` pre-opens `aplay` before first audio arrives,
/// `reset_finished_playback` leaves an unused warm child intact while recycling a drained one,
/// and `stop_playback` reaps the child cleanly with zero leaked processes.
#[test]
fn row1245_alsa_sink_warm_playback_reuses_clean_child_and_recycles_finished_child() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("row1245-alsa-warm-sink");
    let pid_log = dir.path().join("aplay-pids.log");
    let aplay = dir.path().join("fake-aplay.sh");
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\necho \"$$\" >> \"{}\"\nexec cat >/dev/null\n",
            pid_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "1245".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams =
        AlsaCallBridge::with_binaries("/bin/true".to_string(), aplay.to_string_lossy().to_string());
    let sink = streams.open_sink(&handle).expect("open sink");

    // 1. Pre-warm opens one child; repeated warm or idle reset before first write keeps it alive.
    sink.warm_playback().expect("warm playback");
    assert_eq!(sink.spawn_count(), 1);
    sink.reset_finished_playback()
        .expect("reset unused warm child");
    sink.warm_playback().expect("idempotent warm");
    assert_eq!(
        sink.spawn_count(),
        1,
        "unused warm aplay must not be respawned"
    );

    // Wait for fake-aplay to record its first PID.
    let wait_for_pids = |expected: usize| -> Vec<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let lines: Vec<String> = std::fs::read_to_string(&pid_log)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            if lines.len() >= expected || std::time::Instant::now() >= deadline {
                return lines;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let pids1 = wait_for_pids(1);
    assert_eq!(pids1.len(), 1);

    // 2. First write uses the already-warm child without spawning a new process.
    sink.write_16khz_pcm(&speech_frame_20ms(4_000))
        .expect("write to warm child");
    assert_eq!(
        sink.spawn_count(),
        1,
        "writing to a warm child must not spawn a second aplay"
    );

    // 3. After a finished reply, reset_finished_playback drops the drained child and warm_playback
    // prepares a fresh clean child for the next turn.
    sink.reset_finished_playback()
        .expect("recycle drained child");
    assert!(
        !std::path::Path::new(&format!("/proc/{}", pids1[0])).exists(),
        "drained aplay pid {} must be reaped",
        pids1[0]
    );
    sink.warm_playback().expect("warm second turn child");
    assert_eq!(sink.spawn_count(), 2);
    let pids2 = wait_for_pids(2);
    assert_eq!(pids2.len(), 2);
    assert_ne!(pids2[0], pids2[1]);

    // 4. Second turn writes directly to the warmed child and stop_playback reaps it cleanly.
    sink.write_16khz_pcm(&speech_frame_20ms(4_000))
        .expect("write to second warm child");
    assert_eq!(sink.spawn_count(), 2);
    sink.stop_playback().expect("stop playback");
    assert!(
        !std::path::Path::new(&format!("/proc/{}", pids2[1])).exists(),
        "active aplay pid {} must be reaped on stop_playback",
        pids2[1]
    );
}

#[tokio::test]
async fn row1335_cascade_tts_wait_between_sentences_is_not_counted_as_late_ticks() {
    struct SlowAfterFirstTts {
        inner: RecordingTts,
        delay: std::time::Duration,
    }

    impl TtsEngine for SlowAfterFirstTts {
        fn synthesize(
            &self,
            dir: &Path,
            voice: &VoiceSpec,
            text: &str,
        ) -> Result<SynthesizedAudio, DaemonError> {
            if !self.inner.calls().is_empty() {
                std::thread::sleep(self.delay);
            }
            self.inner.synthesize(dir, voice, text)
        }

        fn release(&self) {}
    }

    struct CountingSink {
        writes: AtomicUsize,
    }

    impl CallAudioSink for CountingSink {
        fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.writes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let logs = crate::logging::capture::start();
    let dir = TestTempDir::new("chariox-r1335-tts-wait");
    let sink = Arc::new(CountingSink {
        writes: AtomicUsize::new(0),
    });
    // 5 frames (100 ms) per sentence; synthesis of each later sentence takes 250 ms, so the
    // reply waits about 150 ms for speech between sentences.
    let tts = Arc::new(SlowAfterFirstTts {
        inner: RecordingTts::new(16_000, 1_600),
        delay: std::time::Duration::from_millis(250),
    });
    let call_id = "call-row1335-tts-wait";
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            call_id,
            "0",
            "+14155550199",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Sentence one. Sentence two. Sentence three.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while sink.writes.load(Ordering::Relaxed) < 15 && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    drop(tx);
    cancel.store(true, Ordering::Release);
    let _summary = driver.await.unwrap().expect("driver exits cleanly");
    assert_eq!(
        sink.writes.load(Ordering::Relaxed),
        15,
        "all 3 sentences must play"
    );

    let audio_logs: Vec<String> = logs
        .records()
        .into_iter()
        .filter(|record| record.starts_with("calls.audio ") && record.contains(call_id))
        .collect();
    assert_eq!(audio_logs.len(), 1, "{audio_logs:?}");
    let line = &audio_logs[0];
    let max_lag = line
        .split("\"max_tick_lag_ms\":")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|digits| digits.parse::<u64>().ok())
        .expect("max_tick_lag_ms in calls.audio summary");
    assert!(
        max_lag < 100,
        "waiting ~150 ms for the next sentence's speech must not be reported as tick lag: {line}"
    );
}

#[test]
fn row1335_alsa_sink_does_not_count_the_underrun_left_by_an_idle_pause() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestTempDir::new("chariox-r1335-alsa-pause");
    let arecord = dir.path().join("fake-arecord");
    let aplay = dir.path().join("fake-aplay");
    let frame = speech_frame_20ms(4_000);
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    // Like ALSA, report the xrun when the writes after a gap arrive: once after the second
    // frame (which follows an idle pause) and once after the third (a short stall).
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\n\
             head -c {two} >/dev/null\n\
             echo \"underrun!!! (at least 1180.000 ms long)\" >&2\n\
             head -c {one} >/dev/null\n\
             echo \"underrun!!! (at least 60.000 ms long)\" >&2\n\
             cat >/dev/null\n",
            two = frame.len() * 2,
            one = frame.len(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "r1335-pause".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&frame).unwrap();
    // An idle caller turn between two replies.
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    sink.write_16khz_pcm(&frame).unwrap();
    // A short stall inside the reply: aplay reports a second xrun, which is a real dropout.
    std::thread::sleep(std::time::Duration::from_millis(300));
    sink.write_16khz_pcm(&frame).unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.underrun_count() < 1 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    sink.stop_playback().unwrap();
    assert_eq!(
        sink.underrun_count(),
        1,
        "the xrun after an idle pause between replies is not a dropout; the later one is"
    );
}

#[test]
fn row1335_alsa_sink_stop_does_not_wait_for_a_stderr_pipe_held_by_a_descendant() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestTempDir::new("chariox-r1335-alsa-held-stderr");
    let arecord = dir.path().join("fake-arecord");
    let aplay = dir.path().join("fake-aplay");
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    // A background descendant keeps aplay's stderr open after aplay itself is killed.
    std::fs::write(
        &aplay,
        "#!/bin/sh\nsleep 4 </dev/null >/dev/null &\ncat >/dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "r1335-held-stderr".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&speech_frame_20ms(4_000)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));

    let started = std::time::Instant::now();
    sink.stop_playback().unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "stop_playback must not wait for the stderr reader of a reaped aplay: {elapsed:?}"
    );
}

#[test]
fn row1335_alsa_sink_counts_underruns_of_an_aplay_restarted_after_barge_in() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TestTempDir::new("chariox-r1335-alsa-restart");
    let arecord = dir.path().join("fake-arecord");
    let aplay = dir.path().join("fake-aplay");
    let frame = speech_frame_20ms(4_000);
    std::fs::write(&arecord, "#!/bin/sh\nexit 0\n").unwrap();
    // Every aplay reports one xrun after its first frame: a real dropout at the start of playback.
    std::fs::write(
        &aplay,
        format!(
            "#!/bin/sh\n\
             head -c {one} >/dev/null\n\
             echo \"underrun!!! (at least 30.000 ms long)\" >&2\n\
             cat >/dev/null\n",
            one = frame.len(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&aplay, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handle = BridgeHandle {
        call_id: "r1335-restart".to_string(),
        playback_target: super::dsp_bridge::CALL_PLAYBACK_PCM.to_string(),
        capture_source: super::dsp_bridge::CALLER_CAPTURE_PCM.to_string(),
        sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        channels: 1,
        call_audio_mode: CallAudioModeState::Call,
        audio_use: CallAudioUse::KernelVoice,
    };
    let streams = AlsaCallBridge::with_binaries(
        arecord.to_string_lossy().to_string(),
        aplay.to_string_lossy().to_string(),
    );
    let sink = streams.open_sink(&handle).expect("open sink");
    sink.write_16khz_pcm(&frame).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    // Barge-in stops playback; the next reply starts a new aplay after more than the idle pause.
    sink.stop_playback().unwrap();
    sink.write_16khz_pcm(&frame).unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while sink.underrun_count() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    sink.stop_playback().unwrap();
    assert_eq!(
        sink.underrun_count(),
        2,
        "a restarted aplay has no pause behind it: its xrun is a dropout"
    );
}

struct FlakyOutageTts {
    fail_first: AtomicUsize,
    calls: Mutex<Vec<String>>,
}

impl TtsEngine for FlakyOutageTts {
    fn synthesize(
        &self,
        _dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.calls.lock().unwrap().push(text.to_string());
        let prev = self.fail_first.load(Ordering::SeqCst);
        if prev > 0
            && self
                .fail_first
                .compare_exchange(prev, prev - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return Err(refuse(
                "calls_tts_failed",
                "simulated network outage during voice clip",
                true,
            ));
        }
        Ok(SynthesizedAudio {
            pcm: vec![1u8; 3200],
            sample_rate_hz: 16_000,
        })
    }

    fn release(&self) {}
}

struct FlakyOutageTranscriber {
    fail_first: AtomicUsize,
    calls: AtomicUsize,
}

impl CallTranscriber for FlakyOutageTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let prev = self.fail_first.load(Ordering::SeqCst);
        let should_fail = prev > 0
            && self
                .fail_first
                .compare_exchange(prev, prev - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok();
        Box::pin(async move {
            if should_fail {
                Err(refuse(
                    "calls_stt_failed",
                    "simulated network outage during transcription",
                    true,
                ))
            } else {
                Ok("Are you still there?".to_string())
            }
        })
    }
}

#[tokio::test]
async fn failed_voice_clip_or_transcription_never_hangs_up_active_call() {
    let dir = TestTempDir::new("chariox-r2240-clip-failure-survives");
    let tts = Arc::new(FlakyOutageTts {
        fail_first: AtomicUsize::new(1),
        calls: Mutex::new(Vec::new()),
    });
    let transcriber = Arc::new(FlakyOutageTranscriber {
        fail_first: AtomicUsize::new(1),
        calls: AtomicUsize::new(0),
    });
    let sink = Arc::new(BufferCallAudioSink::new());
    let cfg = CallAgentConfig::new(
        "2240",
        "0",
        "+14155550199",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    let session = CallAgentSession::new(
        cfg,
        transcriber.clone(),
        Arc::new(StaticResponder {
            reply: Ok("Yes, I am still here.".to_string()),
        }),
        tts.clone(),
        sink.clone(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        ResponderOnly,
        Some("Initial greeting that fails while offline.".to_string()),
    ));

    // Wait for initial greeting TTS attempt to fail, and verify the call loop stays alive!
    let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while tts.calls.lock().unwrap().is_empty() && std::time::Instant::now() < wait_deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !driver.is_finished(),
        "failed greeting TTS clip must never exit and hang up an active call"
    );

    // Caller speaks once -> first STT fails during outage -> call STILL stays alive!
    for _ in 0..(CALL_MIN_SPEECH_FRAMES + 10) {
        let _ = tx.send(speech_frame_20ms(9000));
    }
    for _ in 0..(CALL_HANGOVER_FRAMES + 10) {
        let _ = tx.send(silence_frame_20ms());
    }
    let stt1_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while transcriber.calls.load(Ordering::SeqCst) < 1 && std::time::Instant::now() < stt1_deadline
    {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(transcriber.calls.load(Ordering::SeqCst), 1);
    assert!(
        !driver.is_finished(),
        "failed caller transcription must never exit and hang up an active call"
    );

    // Network returns -> caller speaks again -> transcription + TTS succeed and audio plays!
    for _ in 0..(CALL_MIN_SPEECH_FRAMES + 10) {
        let _ = tx.send(speech_frame_20ms(9000));
    }
    for _ in 0..(CALL_HANGOVER_FRAMES + 10) {
        let _ = tx.send(silence_frame_20ms());
    }
    let reply_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !tts
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|s| s == "Yes, I am still here.")
        && std::time::Instant::now() < reply_deadline
    {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        tts.calls
            .lock()
            .unwrap()
            .iter()
            .any(|s| s == "Yes, I am still here."),
        "voice must recover on the same call once TTS/STT works again: {:?}",
        tts.calls.lock().unwrap()
    );
    assert!(
        !sink.pcm_bytes().is_empty(),
        "voice must recover on the same call once TTS/STT works again"
    );

    cancel.store(true, Ordering::Release);
    drop(tx);
    let summary = driver
        .await
        .unwrap()
        .expect("driver exits cleanly on cancel");
    assert!(summary.cancelled);
    assert_eq!(summary.turns_completed, 1);
}

struct PermanentMissingVoiceTts;

impl TtsEngine for PermanentMissingVoiceTts {
    fn synthesize(
        &self,
        _dir: &std::path::Path,
        _voice: &crate::voice::catalog::VoiceSpec,
        _text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        Err(super::refuse(
            "voice_model_missing",
            "The local voice model is not downloaded. Download it, then try again.",
            false,
        ))
    }

    fn release(&self) {}
}

#[tokio::test]
async fn unrecoverable_voice_error_ends_active_call_with_clear_reason() {
    let dir = TestTempDir::new("chariox-r2498-unrecoverable-voice");
    let tts = Arc::new(PermanentMissingVoiceTts);
    let transcriber = Arc::new(FlakyOutageTranscriber {
        fail_first: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });
    let sink = Arc::new(BufferCallAudioSink::new());
    let cfg = CallAgentConfig::new(
        "2498-unrecoverable",
        "0",
        "+14155550199",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    let session = CallAgentSession::new(
        cfg,
        transcriber,
        Arc::new(StaticResponder {
            reply: Ok("Unreachable".to_string()),
        }),
        tts,
        sink.clone(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel,
        ResponderOnly,
        Some("Greeting when no voice can come back.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !driver.is_finished() && std::time::Instant::now() < deadline {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        driver.is_finished(),
        "an unrecoverable voice error must end the call immediately"
    );
    let err = driver
        .await
        .unwrap()
        .expect_err("unrecoverable voice error must return Err with a clear reason");
    assert!(
        err.to_string().contains("voice_model_missing"),
        "expected voice_model_missing error, got: {err}"
    );
    assert!(
        sink.pcm_bytes().is_empty(),
        "no broken audio should be written to the line"
    );
}

struct PerSentenceErrorTts {
    calls: Mutex<Vec<String>>,
}

impl TtsEngine for PerSentenceErrorTts {
    fn synthesize(
        &self,
        _dir: &std::path::Path,
        _voice: &crate::voice::catalog::VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        self.calls.lock().unwrap().push(text.to_string());
        if text.contains("Timed out") {
            return Err(super::refuse(
                "voice_synthesis_timeout",
                "Local voice synthesis timed out. Try a shorter reply.",
                false,
            ));
        }
        if text.contains("Empty") {
            return Err(super::refuse(
                "voice_synthesis_failed",
                "Local voice synthesis produced empty audio. Try again.",
                true,
            ));
        }
        Ok(SynthesizedAudio {
            pcm: vec![0x22; 1600],
            sample_rate_hz: 16_000,
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn per_sentence_timeout_and_empty_audio_skip_only_that_sentence_and_keep_call_open() {
    struct RecordingSkippedConversation {
        skipped: Arc<Mutex<Vec<String>>>,
    }
    impl DuplexConversation for RecordingSkippedConversation {
        fn next_speech(&mut self, _caller_speaking: bool) -> Option<String> {
            None
        }
        fn on_event(&mut self, _event: &CallLoopEvent, _agent_speaking: bool) {}
        fn on_sentence_not_said(&mut self, sentence: &str, _reason: &str) {
            self.skipped.lock().unwrap().push(sentence.to_string());
        }
    }

    let dir = TestTempDir::new("chariox-r2498-per-sentence-skip");
    let tts = Arc::new(PerSentenceErrorTts {
        calls: Mutex::new(Vec::new()),
    });
    let transcriber = Arc::new(FlakyOutageTranscriber {
        fail_first: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });
    let sink = Arc::new(BufferCallAudioSink::new());
    let cfg = CallAgentConfig::new(
        "2498-per-sentence",
        "0",
        "+14155550199",
        ModemCallDirection::Incoming,
        dir.path().to_path_buf(),
    );
    let session = CallAgentSession::new(
        cfg,
        transcriber,
        Arc::new(StaticResponder {
            reply: Ok("Reply after skip.".to_string()),
        }),
        tts.clone(),
        sink.clone(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let skipped = Arc::new(Mutex::new(Vec::new()));
    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        RecordingSkippedConversation {
            skipped: Arc::clone(&skipped),
        },
        Some("Timed out first. Empty second. Spoken third.".to_string()),
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !tts
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|s| s == "Spoken third.")
        && std::time::Instant::now() < deadline
    {
        let _ = tx.send(silence_frame_20ms());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !driver.is_finished(),
        "per-sentence timeout or empty audio must keep the call open"
    );
    let calls = tts.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            "Timed out first.".to_string(),
            "Empty second.".to_string(),
            "Spoken third.".to_string(),
        ],
        "each unpronounceable/timed-out sentence must be attempted once and skipped without blocking later sentences"
    );
    assert_eq!(
        skipped.lock().unwrap().clone(),
        vec!["Timed out first.".to_string(), "Empty second.".to_string()],
        "skipped sentences must be reported to the conversation so the agent knows they were not said"
    );
    assert!(
        !sink.pcm_bytes().is_empty(),
        "the following sentence must play after skipping bad sentences"
    );

    cancel.store(true, Ordering::Release);
    drop(tx);
    let summary = driver.await.unwrap().expect("clean cancel exit");
    assert!(summary.cancelled);
}

/// Row 2184 / Row 1245: proves both immediate `speech_notify` wakeup and immediate first-audio
/// flush after synthesis without relying on tight wall-clock thresholds, by setting the outbound
/// playback tick interval to 60 s and verifying `SynthFirstAudio` + `AudioOut` arrive without
/// waiting for a tick.
#[tokio::test]
async fn row_2184_cascade_wakes_and_flushes_first_audio_without_playback_tick() {
    use super::agent_loop::{DuplexConversation, LoopStage};

    struct NotifyWakeConversation {
        polls: usize,
        ready_after_initial_tick: Arc<tokio::sync::Notify>,
        speech_notify: Arc<tokio::sync::Notify>,
        pending_speech: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
        stages: Arc<std::sync::Mutex<Vec<LoopStage>>>,
        audio_out: Arc<tokio::sync::Notify>,
    }

    impl DuplexConversation for NotifyWakeConversation {
        fn next_speech(&mut self, _caller_speaking: bool) -> Option<String> {
            self.polls += 1;
            if self.polls == 2 {
                // Poll 1 precedes the immediate t=0 interval tick; poll 2 runs right after it,
                // when the next playback tick is 60 s away.
                self.ready_after_initial_tick.notify_one();
            }
            self.pending_speech.lock().unwrap().pop_front()
        }

        fn on_event(&mut self, _event: &CallLoopEvent, _agent_speaking: bool) {}

        fn on_stage(&mut self, stage: LoopStage) {
            self.stages.lock().unwrap().push(stage);
            if stage == LoopStage::AudioOut {
                self.audio_out.notify_one();
            }
        }

        fn speech_notify(&self) -> Option<Arc<tokio::sync::Notify>> {
            Some(Arc::clone(&self.speech_notify))
        }
    }

    #[derive(Default)]
    struct WakeSink {
        writes: AtomicUsize,
    }

    impl CallAudioSink for WakeSink {
        fn write_16khz_pcm(&self, _pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let dir = TestTempDir::new("calls-row2184-clock-free-wake");
    let sink = Arc::new(WakeSink::default());
    let tts = Arc::new(RecordingTts::new(16_000, 1_600));
    let session = CallAgentSession::new(
        CallAgentConfig::new(
            "call-row2184-wake",
            "0",
            "+14155550184",
            ModemCallDirection::Incoming,
            dir.path().to_path_buf(),
        ),
        Arc::new(FixedTranscriber("")),
        Arc::new(StaticResponder {
            reply: Ok(String::new()),
        }),
        tts,
        sink.clone(),
    );

    let (tx, rx) = std::sync::mpsc::channel();
    let capture = Box::new(PacedChannelCapture {
        rx,
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let ready_after_initial_tick = Arc::new(tokio::sync::Notify::new());
    let speech_notify = Arc::new(tokio::sync::Notify::new());
    let pending_speech = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let stages = Arc::new(std::sync::Mutex::new(Vec::new()));
    let audio_out = Arc::new(tokio::sync::Notify::new());

    let conversation = NotifyWakeConversation {
        polls: 0,
        ready_after_initial_tick: Arc::clone(&ready_after_initial_tick),
        speech_notify: Arc::clone(&speech_notify),
        pending_speech: Arc::clone(&pending_speech),
        stages: Arc::clone(&stages),
        audio_out: Arc::clone(&audio_out),
    };

    let driver = tokio::spawn(super::voice_driver::run_call_voice_duplex_with_tick(
        session,
        capture,
        cancel.clone(),
        conversation,
        None,
        std::time::Duration::from_secs(60),
    ));

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ready_after_initial_tick.notified(),
    )
    .await
    .expect("driver must finish initial tick and enter idle select");

    pending_speech
        .lock()
        .unwrap()
        .push_back("Immediate wake reply.".to_string());
    speech_notify.notify_one();

    tokio::time::timeout(std::time::Duration::from_secs(5), audio_out.notified())
        .await
        .expect("cascade must wake TTS and flush first audio without waiting for the 60 s playback tick");

    let recorded = stages.lock().unwrap().clone();
    let synth_pos = recorded
        .iter()
        .position(|s| *s == LoopStage::SynthFirstAudio)
        .expect("SynthFirstAudio stage recorded");
    let out_pos = recorded
        .iter()
        .position(|s| *s == LoopStage::AudioOut)
        .expect("AudioOut stage recorded");
    assert!(
        synth_pos < out_pos,
        "SynthFirstAudio must precede AudioOut: {recorded:?}"
    );
    assert!(
        sink.writes.load(Ordering::SeqCst) > 0,
        "first synthesized audio frame must be flushed to the sink immediately"
    );

    cancel.store(true, Ordering::Release);
    speech_notify.notify_one();
    drop(tx);
    let summary = tokio::time::timeout(std::time::Duration::from_secs(5), driver)
        .await
        .expect("driver exits promptly on cancel")
        .unwrap()
        .expect("driver exits cleanly");
    assert!(summary.outbound_bytes_written > 0);
}
