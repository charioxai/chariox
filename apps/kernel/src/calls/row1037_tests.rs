//! Row 1037 unit and live tests: ALSA DSP call audio bridge, warm persistent Piper worker,
//! live streaming Whisper partial transcription, sentence-chunked streaming TTS with barge-in,
//! offline 2G fallback, and real OnePlus 6 12-11 cellular call audio replay.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::piper_worker::parse_wav_pcm16;
use super::*;
use crate::dictation::streaming::{
    DEFAULT_HANGOVER_FRAMES, DEFAULT_MIN_SPEECH_FRAMES, MIN_PARTIAL_DELTA_BYTES, VAD_FRAME_BYTES,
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
        CallDirection::Incoming,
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
    for _ in 0..DEFAULT_MIN_SPEECH_FRAMES {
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
        CallDirection::Incoming,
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
    for _ in 0..(DEFAULT_HANGOVER_FRAMES + 5) {
        rx_pcm.extend_from_slice(&silence);
    }

    let mut capture = SliceCallAudioCapture::new(rx_pcm);
    let cancel = AtomicBool::new(false);
    let summary = run_call_voice_duplex(&mut session, &mut capture, &cancel, None)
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
    let transcriber = Arc::new(
        LocalWhisperCallTranscriber::from_dictation_dir(&dictation_dir).with_language("en"),
    );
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
        CallDirection::Incoming,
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
    for _ in 0..(DEFAULT_HANGOVER_FRAMES + 5) {
        turn_pcm.extend_from_slice(&silence_frame_20ms());
    }
    let mut capture = SliceCallAudioCapture::new(turn_pcm);
    let cancel = AtomicBool::new(false);
    let summary = run_call_voice_duplex(&mut session, &mut capture, &cancel, None)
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
            CallDirection::Incoming,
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

    let err = run_call_voice_duplex(&mut session, &mut capture, &cancel, Some("Hello there."))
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
        CallDirection::Incoming,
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
    let cancel_notify = Arc::new(tokio::sync::Notify::new());

    let driver = tokio::spawn(run_call_voice_duplex_owned(
        session,
        capture,
        cancel.clone(),
        cancel_notify.clone(),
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
    for _ in 0..DEFAULT_MIN_SPEECH_FRAMES {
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
    cancel_notify.notify_waiters();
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

struct TestVoiceFactory {
    fail_build: AtomicBool,
    builds: AtomicUsize,
    capture_stops: Arc<AtomicUsize>,
    sink: Arc<BufferCallAudioSink>,
}

impl CallVoiceFactory for TestVoiceFactory {
    fn build_session(
        &self,
        modem_id: &str,
        call: &CallRecord,
        _bridge: &BridgeHandle,
        max_call_duration_secs: u32,
    ) -> Result<CallVoiceSessionParts, DaemonError> {
        self.builds.fetch_add(1, Ordering::AcqRel);
        if self.fail_build.load(Ordering::Acquire) {
            return Err(refuse(
                "calls_voice_init_failed",
                "simulated voice init error",
                false,
            ));
        }
        let dir = std::env::temp_dir();
        let tts = Arc::new(RecordingTts::new(16_000, 1600));
        let mut cfg = CallAgentConfig::new(
            call.id.clone(),
            modem_id,
            call.number.clone(),
            call.direction,
            dir,
        );
        cfg.max_call_duration_secs = max_call_duration_secs;
        let session = CallAgentSession::new(
            cfg,
            Arc::new(FixedTranscriber("hello")),
            Arc::new(StaticResponder {
                reply: Ok("Hello from agent.".to_string()),
            }),
            tts,
            self.sink.clone(),
        );
        // Paced capture that stays open until cancelled/dropped.
        let (_tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let capture = Box::new(BlockingUntilCancelCapture {
            stops: self.capture_stops.clone(),
            _rx: rx,
        });
        Ok(CallVoiceSessionParts {
            session,
            capture,
            initial_greeting: Some("Hello, assistant speaking.".to_string()),
        })
    }
}

struct BlockingUntilCancelCapture {
    stops: Arc<AtomicUsize>,
    _rx: std::sync::mpsc::Receiver<Vec<u8>>,
}

impl CallAudioCapture for BlockingUntilCancelCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let len = VAD_FRAME_BYTES.min(buf.len());
        buf[..len].fill(0);
        Ok(len)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

#[tokio::test]
async fn call_service_auto_answer_starts_voice_driver_and_hangup_and_take_over_stop_it_cleanly() {
    let dir = TestTempDir::new("chariox-r1037-service-lifecycle");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let capture_stops = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(BufferCallAudioSink::new());
    let factory = Arc::new(TestVoiceFactory {
        fail_build: AtomicBool::new(false),
        builds: AtomicUsize::new(0),
        capture_stops: capture_stops.clone(),
        sink: sink.clone(),
    });
    let service = CallService::with_parts_and_voice(
        dir.path().to_path_buf(),
        backend.clone(),
        bridge.clone(),
        factory.clone(),
    );
    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        allowed_numbers: vec!["+14155550101".to_string()],
        ..CallPolicy::default()
    };
    service.update_policy(policy).unwrap();

    // 1. Incoming auto-answered call starts the bridge AND the live voice driver (greeting plays).
    let c1 = backend
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate c1");
    let outcome = service
        .handle_incoming_call("0", &c1.id, 600)
        .await
        .expect("auto-answer succeeds");
    assert!(matches!(outcome, IncomingCallOutcome::Answered { .. }));
    assert!(service.has_active_voice_driver("0", &c1.id));
    assert!(bridge.is_bridged(&c1.id));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while sink.pcm_bytes().is_empty() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(
        !sink.pcm_bytes().is_empty(),
        "voice driver must actually speak greeting once call is answered"
    );

    // 2. Take-over stops the voice driver and restores the bridge WITHOUT hanging up the modem call.
    service
        .take_over_call("0", &c1.id)
        .await
        .expect("take over succeeds");
    assert!(!service.has_active_voice_driver("0", &c1.id));
    assert!(!bridge.is_bridged(&c1.id));
    assert!(capture_stops.load(Ordering::Acquire) >= 1);
    assert!(sink.stop_count() >= 1);
    assert_eq!(
        service.active_calls().len(),
        1,
        "take-over keeps call active"
    );
    service
        .hangup_call("0", &c1.id)
        .await
        .expect("final hangup");

    // 3. Hang-up stops the voice driver and restores the bridge cleanly.
    let c2 = backend
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate c2");
    service
        .handle_incoming_call("0", &c2.id, 600)
        .await
        .unwrap();
    assert!(service.has_active_voice_driver("0", &c2.id));
    service.hangup_call("0", &c2.id).await.unwrap();
    assert!(!service.has_active_voice_driver("0", &c2.id));
    assert!(!bridge.is_bridged(&c2.id));
    assert!(capture_stops.load(Ordering::Acquire) >= 2);

    // 4. If voice driver setup fails, bridge is rolled back and modem call is hung up (no muted handset leak).
    factory.fail_build.store(true, Ordering::Release);
    let c3 = backend
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate c3");
    let err = service
        .handle_incoming_call("0", &c3.id, 600)
        .await
        .expect_err("voice setup error must fail answer_call cleanly");
    assert!(err.to_string().contains("simulated voice init error"));
    assert!(
        !bridge.is_bridged(&c3.id),
        "bridge must roll back on voice init error"
    );
    assert!(service.active_calls().is_empty());
}

struct FailingInferenceTranscriber;

impl CallTranscriber for FailingInferenceTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        Box::pin(async move {
            Err(super::refuse(
                "calls_whisper_model_missing",
                "Simulated missing Whisper model discovered during first caller utterance.",
                false,
            ))
        })
    }
}

struct SpeechThenSilenceCapture {
    emitted: usize,
    stops: Arc<AtomicUsize>,
}

impl CallAudioCapture for SpeechThenSilenceCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        let len = VAD_FRAME_BYTES.min(buf.len());
        self.emitted += 1;
        if self.emitted <= 25 {
            // 500 ms of voiced 440 Hz tone to trigger VAD speech start
            let (chunks, _) = buf[..len].as_chunks_mut::<2>();
            for (idx, chunk) in chunks.iter_mut().enumerate() {
                let sample = ((idx as f32 * 0.17).sin() * 14_000.0) as i16;
                chunk.copy_from_slice(&sample.to_le_bytes());
            }
        } else {
            // Trailing silence to finalize the utterance and trigger Whisper inference
            std::thread::sleep(std::time::Duration::from_millis(5));
            buf[..len].fill(0);
        }
        Ok(len)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

struct PostSetupFailingVoiceFactory {
    capture_stops: Arc<AtomicUsize>,
    sink: Arc<BufferCallAudioSink>,
}

impl CallVoiceFactory for PostSetupFailingVoiceFactory {
    fn build_session(
        &self,
        modem_id: &str,
        call: &CallRecord,
        _bridge: &BridgeHandle,
        max_call_duration_secs: u32,
    ) -> Result<CallVoiceSessionParts, DaemonError> {
        let mut cfg = CallAgentConfig::new(
            call.id.clone(),
            modem_id,
            call.number.clone(),
            call.direction,
            std::env::temp_dir(),
        );
        cfg.max_call_duration_secs = max_call_duration_secs;
        cfg.streaming_partials = false;
        let session = CallAgentSession::new(
            cfg,
            Arc::new(FailingInferenceTranscriber),
            Arc::new(StaticResponder {
                reply: Ok("Unreachable.".to_string()),
            }),
            Arc::new(RecordingTts::new(16_000, 800)),
            self.sink.clone(),
        );
        Ok(CallVoiceSessionParts {
            session,
            capture: Box::new(SpeechThenSilenceCapture {
                emitted: 0,
                stops: self.capture_stops.clone(),
            }),
            initial_greeting: None,
        })
    }
}

#[tokio::test]
async fn post_setup_voice_driver_failure_releases_bridge_hangs_up_and_publishes_error() {
    let dir = TestTempDir::new("chariox-r1037-post-setup-failure");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let capture_stops = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(BufferCallAudioSink::new());
    let factory = Arc::new(PostSetupFailingVoiceFactory {
        capture_stops: capture_stops.clone(),
        sink: sink.clone(),
    });
    let service = CallService::with_parts_and_voice(
        dir.path().to_path_buf(),
        backend.clone(),
        bridge.clone(),
        factory,
    );
    let mut events = service.subscribe_voice_events();

    let call = backend
        .simulate_incoming_call("0", "+14155550199")
        .expect("simulate call");
    service
        .answer_call("0", &call.id)
        .await
        .expect("answer succeeds before first utterance fails");

    let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("voice failure event must arrive promptly")
        .expect("voice event channel open");
    match event {
        super::CallVoiceLifecycleEvent::Failed(failure) => {
            assert_eq!(failure.modem_id, "0");
            assert_eq!(failure.call_id, call.id);
            assert_eq!(failure.code, "calls_whisper_model_missing");
            assert!(failure.message.contains("missing Whisper model"));
        }
        other => panic!("expected Failed lifecycle event, got {other:?}"),
    }

    // Supervisor settled call records, bridge, modem hang-up, and failure lookup
    assert!(!service.has_active_voice_driver("0", &call.id));
    assert!(service.active_calls().is_empty());
    assert!(
        !bridge.is_bridged(&call.id),
        "DSP bridge must be released on post-setup voice driver error"
    );
    assert!(capture_stops.load(Ordering::Acquire) >= 1);
    let recorded = service
        .voice_failure("0", &call.id)
        .expect("failure must be queryable on service");
    assert_eq!(recorded.code, "calls_whisper_model_missing");

    // Modem call was hung up so caller is not left in an answered silent call
    let calls = backend.list_calls("0").await.expect("list calls");
    let settled = calls
        .into_iter()
        .find(|c| c.id == call.id)
        .expect("call exists");
    assert_eq!(settled.state, CallState::Terminated);
}

#[test]
fn kernel_bootstrap_wires_production_voice_factory_into_call_service() {
    let config = crate::config::DaemonConfig::for_tests();
    let app = crate::app::DaemonApp::bootstrap(config).expect("bootstrap kernel app");
    assert!(
        app.calls().has_voice_factory(),
        "production kernel CallService must be wired with the AlsaCharioxVoiceFactory"
    );
}

struct LiveSlotResponder {
    should_hangup: Arc<AtomicBool>,
}

impl CallAgentResponder for LiveSlotResponder {
    fn reply(&self, turn: CallAgentTurn) -> CallFuture<'_, String> {
        let lower = turn.caller_transcript.to_ascii_lowercase();
        let should_hangup = Arc::clone(&self.should_hangup);
        let text = if lower.contains("goodbye")
            || lower.contains("bye")
            || lower.contains("hang up")
        {
            should_hangup.store(true, Ordering::Release);
            "Got it, ending the call now. Goodbye!".to_string()
        } else if lower.contains("stop") || lower.contains("quiet") || lower.contains("wait") {
            "I heard your interruption and stopped right away. Say goodbye whenever you want to end the call.".to_string()
        } else {
            format!(
                "I heard you say: {}. This is the Chariox assistant speaking from your OnePlus six with local Piper voice and streaming Whisper. You can interrupt me right now while I am still speaking to verify barge in, or say goodbye to finish.",
                turn.caller_transcript.trim()
            )
        };
        Box::pin(async move { Ok(text) })
    }
}

/// Real cellular call driver for Row 1037 on the OnePlus 6 (`--ignored --nocapture`).
///
/// Waits for an incoming call from `CHARIOX_CALL_TEST_ALLOW_NUMBER`, auto-answers via real
/// `mmcli`, runs `CallService` + `AlsaCallBridge` + `AlsaCharioxVoiceFactory` (Piper + Whisper +
/// concurrent full-duplex barge-in), records all transcript events, and tears down cleanly.
#[tokio::test]
#[ignore = "requires real OnePlus 6 cellular modem, patched q6voice modules, Piper, and Whisper"]
async fn live_row1037_real_cellular_call_agent_voice_and_barge_in() {
    let allow_number = std::env::var("CHARIOX_CALL_TEST_ALLOW_NUMBER")
        .expect("set CHARIOX_CALL_TEST_ALLOW_NUMBER to the expected caller E.164 number");
    let voice_dir = PathBuf::from(
        std::env::var("CHARIOX_CALL_TEST_VOICE_DIR")
            .expect("set CHARIOX_CALL_TEST_VOICE_DIR to the Piper voice directory"),
    );
    let whisper_model = PathBuf::from(
        std::env::var("CHARIOX_CALL_TEST_WHISPER_MODEL")
            .expect("set CHARIOX_CALL_TEST_WHISPER_MODEL to ggml-base-q5_1.bin"),
    );
    let wait_secs: u64 = std::env::var("CHARIOX_CALL_TEST_WAIT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let evidence_dir = std::env::var("CHARIOX_CALL_TEST_EVIDENCE_DIR")
        .ok()
        .map(PathBuf::from);

    let dir = TestTempDir::new("chariox-r1037-live-call");
    let observer = Arc::new(VecTranscriptObserver::new());
    let should_hangup = Arc::new(AtomicBool::new(false));
    let voice = VoiceSpec::default_en();
    let factory = Arc::new(
        AlsaCharioxVoiceFactory::new(
            voice_dir,
            whisper_model,
            voice,
            Arc::new(LiveSlotResponder {
                should_hangup: Arc::clone(&should_hangup),
            }),
        )
        .with_transcript_observer(observer.clone())
        .with_initial_greeting(
            "Hello, this is the Chariox assistant on your OnePlus six. Ask me a question, and try interrupting me while I am speaking.",
        ),
    );
    let service = CallService::new_with_mmcli_and_voice(dir.path().to_path_buf(), factory);
    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        default_country_code: Some("+49".to_string()),
        allowed_numbers: vec![allow_number.clone()],
        max_call_duration_secs: 180,
        ..CallPolicy::default()
    };
    service.update_policy(policy).expect("save live policy");

    let modems = service.list_modems().await.expect("list modems");
    let modem = modems
        .iter()
        .find(|m| m.voice_capable)
        .or_else(|| modems.first())
        .expect("at least one modem present");
    let modem_id = modem.id.clone();
    eprintln!("ROW1037_ARMED modem_id={modem_id} allow={allow_number} wait_secs={wait_secs}");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
    let incoming_call = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting {wait_secs}s for incoming cellular call"
        );
        if let Ok(calls) = service.list_calls(&modem_id).await {
            if let Some(ringing) = calls
                .into_iter()
                .find(|c| c.direction == CallDirection::Incoming && c.state == CallState::RingingIn)
            {
                break ringing;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    };

    let outcome = service
        .handle_incoming_call(&modem_id, &incoming_call.id, 600)
        .await
        .expect("auto-answer real incoming call");
    assert!(
        matches!(outcome, IncomingCallOutcome::Answered { .. }),
        "expected AutoAnswer, got {outcome:?}"
    );
    eprintln!(
        "ROW1037_ANSWERED call_id={} number={}",
        incoming_call.id, incoming_call.number
    );

    let call_deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    while std::time::Instant::now() < call_deadline {
        if should_hangup.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            let _ = service.hangup_call(&modem_id, &incoming_call.id).await;
            break;
        }
        let still_active = service
            .list_calls(&modem_id)
            .await
            .ok()
            .is_some_and(|calls| {
                calls
                    .iter()
                    .any(|c| c.id == incoming_call.id && c.state != CallState::Terminated)
            });
        if !still_active {
            let _ = service.hangup_call(&modem_id, &incoming_call.id).await;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    if service.has_active_voice_driver(&modem_id, &incoming_call.id) {
        let _ = service.hangup_call(&modem_id, &incoming_call.id).await;
    }

    let events = observer.events();
    if let Some(ev_dir) = evidence_dir {
        let _ = std::fs::create_dir_all(&ev_dir);
        let mut lines = String::new();
        for ev in &events {
            if let Ok(json) = serde_json::to_string(ev) {
                lines.push_str(&json);
                lines.push('\n');
            }
        }
        let _ = std::fs::write(ev_dir.join("transcript.jsonl"), lines);
    }
    eprintln!(
        "LIVE_ROW1037_REAL_CALL_OK call_id={} transcript_events={}",
        incoming_call.id,
        events.len()
    );
}
