// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::audio::{AudioError, AudioUploads, MAX_UPLOADS, UPLOAD_TTL};
use super::streaming::{
    partial_window, pcm16_rms_dbfs, stabilize_prefix, BargeInDetector, BargeInEvent,
    PartialHypothesis, StreamingPartialTracker, CALL_HANGOVER_FRAMES,
    CALL_MIN_UTTERANCE_SPEECH_FRAMES, MIN_PARTIAL_DELTA_BYTES, PARTIAL_WINDOW_BYTES, SILENCE_DBFS,
    VAD_FRAME_BYTES,
};
use super::{DictationService, ModelSpec, SpeechEngine, Transcription};
use crate::error::DaemonError;
use crate::local::{DictationCommand, DictationProvider, DictationResult};
use crate::test_temp_dir::TestTempDir;

const OWNER: &str = "user-a";
const MODEL_BYTES: &[u8] = b"streaming-test-whisper-model";

struct ProgressiveEngine {
    heard_samples: Mutex<Vec<(usize, Option<String>)>>,
    responses: Mutex<VecDeque<String>>,
}

impl ProgressiveEngine {
    fn new(responses: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            heard_samples: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.iter().map(|s| (*s).to_string()).collect()),
        })
    }

    fn calls(&self) -> Vec<(usize, Option<String>)> {
        self.heard_samples.lock().unwrap().clone()
    }
}

impl SpeechEngine for ProgressiveEngine {
    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        let language = languages.forced();
        assert!(model.exists(), "engine runs only on an installed model");
        self.heard_samples
            .lock()
            .unwrap()
            .push((samples.len(), language.map(str::to_string)));
        let text = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "fallback".to_string());
        Ok(Transcription {
            text,
            language: language.unwrap_or("en").to_string(),
        })
    }

    fn release(&self) {}
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn ready_streaming_service(
    label: &str,
    responses: &[&str],
) -> (TestTempDir, Arc<DictationService>, Arc<ProgressiveEngine>) {
    let dir = TestTempDir::new(label);
    let spec = ModelSpec {
        id: "test-streaming-model".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = ProgressiveEngine::new(responses);
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    (dir, service, engine)
}

fn encode_pcm(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn constant_pcm_bytes(samples: usize, value: i16) -> Vec<u8> {
    let le = value.to_le_bytes();
    let mut out = Vec::with_capacity(samples * 2);
    for _ in 0..samples {
        out.extend_from_slice(&le);
    }
    out
}

fn sine_pcm_bytes(samples: usize, amplitude: f32, freq_hz: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let phase = 2.0 * std::f32::consts::PI * freq_hz * (i as f32) / 16_000.0;
        let sample = (phase.sin() * amplitude)
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn clause_with_pause_bytes(speech_ms: usize, pause_ms: usize) -> Vec<u8> {
    let mut pcm = sine_pcm_bytes(16 * speech_ms, 8_000.0, 440.0);
    pcm.resize(pcm.len() + 16 * pause_ms * 2, 0);
    pcm
}

fn error_parts(error: DaemonError) -> (String, String, bool) {
    match error {
        DaemonError::RelayTransport {
            code,
            message,
            retryable,
            ..
        } => (code, message, retryable),
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn snapshot_is_non_consuming_preserves_order_and_refreshes_ttl() {
    let mut uploads = AudioUploads::default();
    let chunk1 = vec![0x01, 0x02, 0x03, 0x04];
    let chunk2 = vec![0x05, 0x06, 0x07, 0x08];
    let chunk3 = vec![0x09, 0x0A, 0x0B, 0x0C];

    uploads
        .append(OWNER, "rec-snap", 0, &encode_pcm(&chunk1))
        .unwrap();
    assert_eq!(uploads.snapshot(OWNER, "rec-snap").unwrap(), chunk1);

    // Owner isolation on snapshot.
    assert_eq!(
        uploads.snapshot("user-b", "rec-snap"),
        Err(AudioError::Unknown)
    );

    // Appending more audio after snapshot keeps exact byte order.
    uploads
        .append(OWNER, "rec-snap", 4, &encode_pcm(&chunk2))
        .unwrap();
    let mut expected_mid = Vec::new();
    expected_mid.extend_from_slice(&chunk1);
    expected_mid.extend_from_slice(&chunk2);
    assert_eq!(uploads.snapshot(OWNER, "rec-snap").unwrap(), expected_mid);

    uploads
        .append(OWNER, "rec-snap", 8, &encode_pcm(&chunk3))
        .unwrap();
    let mut expected_all = expected_mid.clone();
    expected_all.extend_from_slice(&chunk3);
    assert_eq!(uploads.take(OWNER, "rec-snap").unwrap(), expected_all);
    assert_eq!(
        uploads.snapshot(OWNER, "rec-snap"),
        Err(AudioError::Unknown)
    );
    assert_eq!(uploads.take(OWNER, "rec-snap"), Err(AudioError::Unknown));

    // TTL refresh and eviction.
    uploads
        .append(OWNER, "rec-ttl", 0, &encode_pcm(&chunk1))
        .unwrap();
    let now = Instant::now();
    let half_ttl = now + UPLOAD_TTL / 2;
    assert_eq!(
        uploads.snapshot_at(OWNER, "rec-ttl", half_ttl).unwrap(),
        chunk1
    );
    // Refreshed at half_ttl, so still alive at half_ttl + (UPLOAD_TTL - 1s).
    let refreshed_alive = half_ttl + UPLOAD_TTL - Duration::from_secs(1);
    assert_eq!(
        uploads
            .snapshot_at(OWNER, "rec-ttl", refreshed_alive)
            .unwrap(),
        chunk1
    );
    // Expired after UPLOAD_TTL elapses without activity.
    let expired = refreshed_alive + UPLOAD_TTL + Duration::from_secs(1);
    assert_eq!(
        uploads.snapshot_at(OWNER, "rec-ttl", expired),
        Err(AudioError::Unknown)
    );
}

#[test]
fn stabilize_prefix_grows_monotonically_case_insensitively() {
    // First hypothesis has nothing to agree with yet.
    assert_eq!(stabilize_prefix("", "Hello wor", ""), "");

    // Second hypothesis agrees on "Hello".
    let s1 = stabilize_prefix("Hello wor", "Hello world how", "");
    assert_eq!(s1, "Hello");

    // Case-insensitive agreement extends the stable prefix while preserving committed casing.
    let s2 = stabilize_prefix("Hello world how", "hello world how are", &s1);
    assert_eq!(s2, "Hello world how");

    // Regressing or diverging next hypothesis never shrinks or mutates committed prefix.
    let s3 = stabilize_prefix("hello world how are", "hello world", &s2);
    assert_eq!(s3, "Hello world how");

    let s4 = stabilize_prefix("different words here", "different words here now", &s2);
    assert_eq!(s4, "Hello world how");
}

#[test]
fn streaming_tracker_caches_below_min_delta_and_bounds_entries() {
    let mut tracker = StreamingPartialTracker::new();

    // Below MIN_PARTIAL_DELTA_BYTES on initial upload returns empty cached partial.
    let initial = tracker
        .cached_if_fresh(OWNER, "u1", 1, (MIN_PARTIAL_DELTA_BYTES - 2) as u64)
        .expect("below minimum delta returns cached empty hypothesis");
    assert_eq!(initial.text, "");
    assert_eq!(initial.stable_prefix, "");
    assert_eq!(initial.processed_bytes, 0);

    // At MIN_PARTIAL_DELTA_BYTES, cache misses so caller runs Whisper.
    assert!(tracker
        .cached_if_fresh(OWNER, "u1", 1, MIN_PARTIAL_DELTA_BYTES as u64)
        .is_none());
    let h1 = tracker.record(
        OWNER,
        "u1",
        1,
        MIN_PARTIAL_DELTA_BYTES as u64,
        "Hello wor",
        "en",
    );
    assert_eq!(h1.text, "Hello wor");
    assert_eq!(h1.stable_prefix, "");
    assert_eq!(h1.processed_bytes, MIN_PARTIAL_DELTA_BYTES as u64);

    // Less than MIN_PARTIAL_DELTA_BYTES of new audio returns cached hypothesis.
    let cached = tracker
        .cached_if_fresh(
            OWNER,
            "u1",
            1,
            (MIN_PARTIAL_DELTA_BYTES + MIN_PARTIAL_DELTA_BYTES / 2) as u64,
        )
        .expect("small delta should reuse cached partial");
    assert_eq!(cached, h1);

    // Once MIN_PARTIAL_DELTA_BYTES of new audio arrives, cache misses and stabilizer advances.
    let second_bytes = (MIN_PARTIAL_DELTA_BYTES * 2) as u64;
    assert!(tracker
        .cached_if_fresh(OWNER, "u1", 1, second_bytes)
        .is_none());
    let h2 = tracker.record(OWNER, "u1", 1, second_bytes, "Hello world today", "en");
    assert_eq!(h2.stable_prefix, "Hello");
    assert_eq!(h2.processed_bytes, second_bytes);

    // Bounded to MAX_UPLOADS entries (evicts oldest when exceeded).
    let base = Instant::now();
    for idx in 0..(MAX_UPLOADS + 2) {
        tracker.record_at(
            OWNER,
            &format!("cap-{idx}"),
            ((idx + 1) as u64, MIN_PARTIAL_DELTA_BYTES as u64),
            "hello",
            "en",
            base + Duration::from_millis(idx as u64),
        );
    }
    assert_eq!(tracker.len(), MAX_UPLOADS);

    // TTL expiration clears old entries.
    let after_ttl = base + UPLOAD_TTL + Duration::from_secs(5);
    assert!(tracker
        .cached_if_fresh_at(OWNER, "cap-5", 6, MIN_PARTIAL_DELTA_BYTES as u64, after_ttl)
        .is_none());
    assert!(tracker.is_empty());
}

#[test]
fn partial_window_caps_long_audio_to_trailing_30_seconds() {
    let short = vec![0x11_u8; 32_000];
    assert_eq!(partial_window(&short).len(), 32_000);

    let mut long = vec![0xAA_u8; PARTIAL_WINDOW_BYTES + 64_000];
    for (idx, byte) in long[64_000..].iter_mut().enumerate() {
        *byte = (idx % 251) as u8;
    }
    let window = partial_window(&long);
    assert_eq!(window.len(), PARTIAL_WINDOW_BYTES);
    assert_eq!(window, &long[64_000..]);
}

#[test]
fn pcm16_rms_dbfs_measures_silence_full_scale_and_tones() {
    assert_eq!(pcm16_rms_dbfs(&[]), SILENCE_DBFS);
    assert_eq!(pcm16_rms_dbfs(&[0x7F]), SILENCE_DBFS);
    assert_eq!(pcm16_rms_dbfs(&vec![0_u8; VAD_FRAME_BYTES]), SILENCE_DBFS);

    // Full-scale square wave at i16::MIN (-32768) => 0.0 dBFS.
    let full_scale = constant_pcm_bytes(320, i16::MIN);
    assert!((pcm16_rms_dbfs(&full_scale) - 0.0).abs() < 1e-4);

    // Full-scale sine wave => ~ -3.01 dBFS.
    let sine = sine_pcm_bytes(320, 32767.0, 400.0);
    let sine_db = pcm16_rms_dbfs(&sine);
    assert!(
        (sine_db - (-3.01)).abs() < 0.1,
        "expected ~ -3.01 dBFS, got {sine_db}"
    );

    // Quiet -50 dBFS tone is well below the -34 dBFS speech threshold.
    let quiet = sine_pcm_bytes(320, 100.0, 400.0);
    assert!(pcm16_rms_dbfs(&quiet) < -45.0);
}

#[test]
fn barge_in_detector_ignores_clicks_triggers_fast_and_honors_hangover() {
    let mut detector = BargeInDetector::new();
    let silence_frame = vec![0_u8; VAD_FRAME_BYTES];
    let speech_frame = sine_pcm_bytes(VAD_FRAME_BYTES / 2, 12_000.0, 350.0);
    assert!(pcm16_rms_dbfs(&speech_frame) > -20.0);

    // Silence stays Silent.
    for _ in 0..10 {
        assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Silent);
        assert!(!detector.is_speaking());
    }

    // Single 20 ms click does NOT trigger SpeechOnset.
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Silent);
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Silent);
    assert!(!detector.is_speaking());

    // Even a 40 ms pop (2 frames) followed by silence does NOT trigger SpeechOnset.
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Silent);
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Silent);
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Silent);
    assert!(!detector.is_speaking());

    // Sustained 60 ms tone (3 frames = 60 ms <= 80 ms budget) triggers SpeechOnset on frame 3.
    let mut onset_ms = None;
    for frame_idx in 1..=5 {
        let event = detector.feed_pcm(&speech_frame);
        if event == BargeInEvent::SpeechOnset {
            onset_ms = Some(frame_idx * 20);
            break;
        }
    }
    assert_eq!(onset_ms, Some(60));
    assert!(detector.is_speaking());
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Speaking);

    // Hangover holds Speaking across brief pauses (up to 14 frames = 280 ms).
    for _ in 0..10 {
        assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Speaking);
    }
    // Resuming speech resets the hangover counter.
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Speaking);

    // 14 frames (280 ms) of silence still holds Speaking; frame 15 (300 ms) ends speech.
    for _ in 0..14 {
        assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Speaking);
    }
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::SpeechEnded);
    assert!(!detector.is_speaking());
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Silent);

    // Multi-frame chunks (80 ms speech, then 320 ms silence) preserve onset and end edges.
    let speech_80ms = sine_pcm_bytes((VAD_FRAME_BYTES / 2) * 4, 12_000.0, 350.0);
    assert_eq!(detector.feed_pcm(&speech_80ms), BargeInEvent::SpeechOnset);
    let silence_320ms = vec![0_u8; VAD_FRAME_BYTES * 16];
    assert_eq!(detector.feed_pcm(&silence_320ms), BargeInEvent::SpeechEnded);

    // Sub-frame (10 ms) chunks accumulate cleanly into 20 ms frames.
    detector.reset();
    let half_speech = &speech_frame[..VAD_FRAME_BYTES / 2];
    let mut sub_onset = false;
    for _ in 0..6 {
        if detector.feed_pcm(half_speech) == BargeInEvent::SpeechOnset {
            sub_onset = true;
        }
    }
    assert!(sub_onset);
}

#[tokio::test]
async fn streaming_partial_then_append_then_final_transcribe_works_end_to_end() {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-streaming-e2e",
        &[
            "Hello world",
            "Hello world [BLANK_AUDIO] how are you",
            "how are you today.",
        ],
    );

    // 0.25 s (8,000 bytes < MIN_PARTIAL_DELTA_BYTES): returns empty cached partial, no engine call.
    let quarter_sec = sine_pcm_bytes(4_000, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    let p0 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(
        p0,
        PartialHypothesis {
            text: String::new(),
            stable_prefix: String::new(),
            language: String::new(),
            processed_bytes: 0,
        }
    );
    assert!(engine.calls().is_empty());

    // Finish clause 1 (0.75 s more speech + 500 ms pause): commits clause 1 once.
    let mut rest_clause1 = sine_pcm_bytes(12_000, 8_000.0, 440.0);
    rest_clause1.resize(rest_clause1.len() + 16_000, 0); // 500 ms silence
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: quarter_sec.len() as u64,
                pcm_base64: encode_pcm(&rest_clause1),
            },
        )
        .await
        .unwrap();
    let p1 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p1.text, "Hello world");
    assert_eq!(p1.stable_prefix, "Hello world");
    assert_eq!(p1.language, "en");
    assert_eq!(engine.calls().len(), 1);
    let mut offset = quarter_sec.len() + rest_clause1.len();

    // Add 0.25 s (delta 8,000 < 16,000): returns cached p1 without invoking engine again.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: offset as u64,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    offset += quarter_sec.len();
    let p1_cached = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p1_cached.text, p1.text);
    assert_eq!(engine.calls().len(), 1);

    // Finish clause 2 (0.75 s speech + 500 ms pause): commits clause 2, strips [BLANK_AUDIO].
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: offset as u64,
                pcm_base64: encode_pcm(&rest_clause1),
            },
        )
        .await
        .unwrap();
    offset += rest_clause1.len();
    let p2 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p2.text, "Hello world how are you");
    assert_eq!(p2.stable_prefix, "Hello world how are you");
    assert_eq!(engine.calls().len(), 2);
    assert_eq!(service.lock().partials.len(), 1);

    // Append final tail without a trailing pause, then Stop: hears [clause 2 context + tail] together.
    let tail_speech = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: offset as u64,
                pcm_base64: encode_pcm(&tail_speech),
            },
        )
        .await
        .unwrap();
    let total_bytes = offset + tail_speech.len();
    let clause1_committed = p1.processed_bytes as usize;

    let DictationResult::Transcript { text, language } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "stream-1".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "Hello world how are you today.");
    assert_eq!(language, "en");
    let calls = engine.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2].0,
        (total_bytes - clause1_committed) / 2 + 2 * super::WHISPER_PAD_SAMPLES,
        "final Transcribe must hear [provisional clause 2 + uncommitted tail] together"
    );
    assert!(
        service.lock().partials.is_empty(),
        "Transcribe must clear StreamingPartialTracker entry"
    );

    // Upload is gone after Transcribe.
    let err = service
        .transcribe_partial(OWNER, "stream-1")
        .await
        .unwrap_err();
    assert_eq!(error_parts(err).0, "dictation_audio_unknown");
}

#[tokio::test]
async fn transcribe_partial_commits_pause_pieces_across_long_recording_and_stop_uses_bounded_overlap(
) {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-streaming-window",
        &[
            "first twenty five seconds",
            "five seconds final ten second tail",
        ],
    );

    // Upload 25 s of speech followed by a 500 ms pause, then 10 s of speech without a trailing pause.
    let first_clause = clause_with_pause_bytes(25_000, 500);
    let tail_clause = sine_pcm_bytes(16_000 * 10, 8_000.0, 440.0);
    let mut full = Vec::with_capacity(first_clause.len() + tail_clause.len());
    full.extend_from_slice(&first_clause);
    full.extend_from_slice(&tail_clause);

    let chunk_size = 160_000;
    let mut offset = 0;
    while offset < full.len() {
        let len = (full.len() - offset).min(chunk_size);
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "long-1".into(),
                    offset: offset as u64,
                    pcm_base64: encode_pcm(&full[offset..offset + len]),
                },
            )
            .await
            .unwrap();
        offset += len;
    }

    let partial = service.transcribe_partial(OWNER, "long-1").await.unwrap();
    assert_eq!(partial.text, "first twenty five seconds");
    let committed_bytes = partial.processed_bytes as usize;
    assert!(committed_bytes >= 25 * 16_000 * 2 && committed_bytes <= first_clause.len());

    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "long-1".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "first twenty five seconds final ten second tail");

    let calls = engine.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].0,
        committed_bytes / 2 + 2 * super::WHISPER_PAD_SAMPLES,
        "partial pass commits only up to the pause midpoint"
    );
    assert_eq!(
        calls[1].0,
        (super::streaming::OVERLAP_CONTEXT_BYTES + full.len() - committed_bytes) / 2
            + 2 * super::WHISPER_PAD_SAMPLES,
        "final transcribe decodes ONLY bounded 2.0 s overlap + 10 s tail instead of re-decoding all 35 s"
    );
}

#[tokio::test]
async fn transcribe_partial_refuses_remote_service_without_consuming_upload() {
    let (_dir, service, engine) =
        ready_streaming_service("dictation-streaming-remote", &["unused"]);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: None,
            },
        )
        .await
        .unwrap();

    let half_sec = constant_pcm_bytes(8_000, 1_000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "remote-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&half_sec),
            },
        )
        .await
        .unwrap();

    let err = service
        .transcribe_partial(OWNER, "remote-1")
        .await
        .unwrap_err();
    let (code, message, retryable) = error_parts(err);
    assert_eq!(code, "dictation_partial_unsupported");
    assert_eq!(
        message,
        "Live streaming partials require an unlocked Vault key or local speech model."
    );
    assert!(!retryable);
    assert!(engine.calls().is_empty());

    // Upload was NOT consumed!
    assert_eq!(
        service.lock().uploads.snapshot(OWNER, "remote-1").unwrap(),
        half_sec
    );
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

/// Real whisper.cpp streaming partials on real 16 kHz mono s16le Piper speech.
/// Run with `--ignored --nocapture` on a host with `CHARIOX_VOICE_LIVE_CACHE` (or `$HOME/.chariox/dev/voice/live-cache`).
#[tokio::test]
#[ignore = "uses real Whisper ggml-base-q5_1.bin and Piper PCM sample from CHARIOX_VOICE_LIVE_CACHE"]
async fn live_whisper_streaming_partials_on_piper_speech() {
    let cache_root = resolve_live_cache_root();
    let pcm_path = cache_root.join("sample_en_16k.pcm");
    let dictation_dir = cache_root.join("dictation");

    let pcm = std::fs::read(&pcm_path).expect("sample_en_16k.pcm must exist in live-cache");
    assert!(
        pcm.len() > 57_600 && pcm.len().is_multiple_of(2),
        "expected >1.8 s of 16 kHz s16le PCM, got {} bytes",
        pcm.len()
    );

    let service = DictationService::new(dictation_dir);
    let upload_id = "vo05-live-whisper-stream";

    // 4 progressive chunks: 0.6s, 1.2s, 1.8s, remainder + 0.25s trailing silence.
    let mut final_chunk = pcm[57_600..].to_vec();
    final_chunk.extend(std::iter::repeat_n(0_u8, 8_000));
    let chunks: [&[u8]; 4] = [
        &pcm[..19_200],
        &pcm[19_200..38_400],
        &pcm[38_400..57_600],
        &final_chunk,
    ];

    let mut offset: u64 = 0;
    let mut prev_stable = String::new();
    let mut partials = Vec::with_capacity(chunks.len());

    for (idx, chunk) in chunks.iter().enumerate() {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: upload_id.into(),
                    offset,
                    pcm_base64: encode_pcm(chunk),
                },
            )
            .await
            .unwrap();
        offset += chunk.len() as u64;

        let started = Instant::now();
        let partial = service.transcribe_partial(OWNER, upload_id).await.unwrap();
        let elapsed_ms = started.elapsed().as_millis();
        println!(
            "VO-05 partial #{}: processed_bytes={} text={:?} stable_prefix={:?} language={:?} elapsed_ms={}",
            idx + 1,
            partial.processed_bytes,
            partial.text,
            partial.stable_prefix,
            partial.language,
            elapsed_ms
        );

        assert!(
            partial.stable_prefix.starts_with(&prev_stable),
            "stable_prefix must grow monotonically: prev={prev_stable:?}, next={:?}",
            partial.stable_prefix
        );
        assert!(
            partial.stable_prefix.len() >= prev_stable.len(),
            "stable_prefix length must not shrink"
        );
        prev_stable = partial.stable_prefix.clone();
        partials.push(partial);
    }

    assert!(
        partials.iter().any(|partial| !partial.text.is_empty()),
        "expected at least one non-empty partial transcript before final Transcribe"
    );

    let final_started = Instant::now();
    let DictationResult::Transcript { text, language } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: upload_id.into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    let final_elapsed_ms = final_started.elapsed().as_millis();
    println!(
        "VO-05 final: total_bytes={offset} text={text:?} language={language:?} elapsed_ms={final_elapsed_ms}"
    );

    let lower = text.to_lowercase();
    assert!(
        lower.contains("build") || lower.contains("built"),
        "expected final transcript to contain 'build'/'built', got {text:?}"
    );
    assert!(
        lower.contains("finished"),
        "expected final transcript to contain 'finished', got {text:?}"
    );
    assert!(
        lower.contains("zero"),
        "expected final transcript to contain 'zero', got {text:?}"
    );
    assert!(
        lower.contains("error"),
        "expected final transcript to contain 'error', got {text:?}"
    );
}

fn assert_starts_with_ci(text: &str, prefix: &str) {
    let text_words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let prefix_words: Vec<String> = prefix.split_whitespace().map(str::to_lowercase).collect();
    assert!(
        text_words.len() >= prefix_words.len() && text_words[..prefix_words.len()] == prefix_words,
        "expected text {text:?} to start (case-insensitively) with stable_prefix {prefix:?}"
    );
}

#[test]
fn streaming_tracker_stitches_30s_sliding_window_without_dropping_prefix() {
    let mut tracker = StreamingPartialTracker::new();
    let bytes_per_sec = 16_000_u64 * 2;

    // 25 s (window_start_bytes == 0).
    let p25 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        25 * bytes_per_sec,
        "We should ship the voice feature next week after testing",
        "en",
    );
    assert_eq!(
        p25.text,
        "We should ship the voice feature next week after testing"
    );
    assert_eq!(p25.stable_prefix, "");
    assert_starts_with_ci(&p25.text, &p25.stable_prefix);

    // 30 s (still at PARTIAL_WINDOW_BYTES, window_start_bytes == 0), ends with cut-off word "partia".
    let p30 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        30 * bytes_per_sec,
        "We should ship the voice feature next week after testing the streaming partia",
        "en",
    );
    assert_eq!(
        p30.stable_prefix,
        "We should ship the voice feature next week after testing"
    );
    assert_starts_with_ci(&p30.text, &p30.stable_prefix);

    // 35 s (window_start_bytes > 0): Whisper only hears 5s..35s, capitalizes the first word
    // of the window, and corrects the unstable trailing word "partia" -> "partials".
    let p35 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        35 * bytes_per_sec,
        "The voice feature next week after testing the streaming partials and barge in",
        "en",
    );
    assert_eq!(
        p35.text,
        "We should ship the voice feature next week after testing the streaming partials and barge in"
    );
    assert_eq!(
        p35.stable_prefix,
        "We should ship the voice feature next week after testing the streaming"
    );
    assert!(p35.stable_prefix.len() > p30.stable_prefix.len());
    assert_starts_with_ci(&p35.text, &p35.stable_prefix);

    // 40 s (window_start_bytes > 0): Whisper hears 10s..40s, exact suffix overlap advances stable_prefix further.
    let p40 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        40 * bytes_per_sec,
        "Next week after testing the streaming partials and barge in detector thoroughly",
        "en",
    );
    assert_eq!(
        p40.text,
        "We should ship the voice feature next week after testing the streaming partials and barge in detector thoroughly"
    );
    assert_eq!(
        p40.stable_prefix,
        "We should ship the voice feature next week after testing the streaming partials and barge in"
    );
    assert!(p40.stable_prefix.len() > p35.stable_prefix.len());
    assert_starts_with_ci(&p40.text, &p40.stable_prefix);

    // 75 s (window jumped past all prior words with zero lexical overlap): anchors cleanly after prior text.
    let p75 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        75 * bytes_per_sec,
        "completely new sentence later",
        "en",
    );
    assert!(p75.text.starts_with(&p40.text));
    assert!(p75.text.ends_with("completely new sentence later"));
    assert_starts_with_ci(&p75.text, &p75.stable_prefix);
    assert!(p75.stable_prefix.len() >= p40.stable_prefix.len());

    // 80 s: subsequent pass overlaps the jumped window and keeps growing stable_prefix.
    let p80 = tracker.record(
        OWNER,
        "long-stitch",
        1,
        80 * bytes_per_sec,
        "completely new sentence later in the call",
        "en",
    );
    assert!(p80.text.starts_with(&p40.text));
    assert!(p80
        .text
        .ends_with("completely new sentence later in the call"));
    assert!(p80.stable_prefix.ends_with("completely new sentence later"));
    assert!(p80.stable_prefix.len() > p75.stable_prefix.len());
    assert_starts_with_ci(&p80.text, &p80.stable_prefix);
}

#[tokio::test]
async fn transcribe_partial_stitches_long_recording_past_30s_end_to_end() {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-streaming-stitch-e2e",
        &[
            "alpha beta gamma delta epsilon",
            "zeta eta",
            "theta iota",
            "kappa lambda",
        ],
    );

    let append_clause = |service: Arc<DictationService>, start_byte: usize, speech_ms: usize| async move {
        let clause = clause_with_pause_bytes(speech_ms, 500);
        let chunk_size = 160_000;
        let mut off = 0;
        while off < clause.len() {
            let len = (clause.len() - off).min(chunk_size);
            service
                .handle(
                    OWNER,
                    DictationCommand::AppendAudio {
                        upload_id: "stitch-e2e".into(),
                        offset: (start_byte + off) as u64,
                        pcm_base64: encode_pcm(&clause[off..off + len]),
                    },
                )
                .await
                .unwrap();
            off += len;
        }
        start_byte + clause.len()
    };

    let mut offset = append_clause(service.clone(), 0, 24_500).await;
    let p25 = service
        .transcribe_partial(OWNER, "stitch-e2e")
        .await
        .unwrap();
    assert_eq!(p25.text, "alpha beta gamma delta epsilon");

    offset = append_clause(service.clone(), offset, 4_500).await;
    let p30 = service
        .transcribe_partial(OWNER, "stitch-e2e")
        .await
        .unwrap();
    assert_eq!(p30.text, "alpha beta gamma delta epsilon zeta eta");
    assert_eq!(p30.stable_prefix, "alpha beta gamma delta epsilon zeta eta");

    offset = append_clause(service.clone(), offset, 4_500).await;
    let p35 = service
        .transcribe_partial(OWNER, "stitch-e2e")
        .await
        .unwrap();
    assert_eq!(
        p35.text,
        "alpha beta gamma delta epsilon zeta eta theta iota"
    );

    let _offset = append_clause(service.clone(), offset, 4_500).await;
    let p40 = service
        .transcribe_partial(OWNER, "stitch-e2e")
        .await
        .unwrap();
    assert_eq!(
        p40.text,
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda"
    );

    let calls = engine.calls();
    assert_eq!(calls.len(), 4);
    assert!(
        calls[1].0 < 10 * 16_000,
        "piece 2 must decode only ~5 s, got {} samples",
        calls[1].0
    );
    assert!(
        calls[2].0 < 10 * 16_000,
        "piece 3 must decode only ~5 s, got {} samples",
        calls[2].0
    );
    assert!(
        calls[3].0 < 10 * 16_000,
        "piece 4 must decode only ~5 s, got {} samples",
        calls[3].0
    );
}

#[test]
fn audio_uploads_meta_and_snapshot_window_track_generation_and_cap_slice() {
    let mut uploads = AudioUploads::default();
    let t0 = Instant::now();
    let chunk = vec![0x22_u8; 64_000];

    // Append 35 s (1,120,000 bytes) in 64,000-byte chunks (17.5 chunks).
    let mut offset = 0;
    let total = 35 * 16_000 * 2;
    while offset < total {
        let len = (total - offset).min(chunk.len());
        uploads
            .append_at(
                OWNER,
                "gen-1",
                offset as u64,
                &encode_pcm(&chunk[..len]),
                t0,
            )
            .unwrap();
        offset += len;
    }

    let (gen1, meta_bytes) = uploads.meta_at(OWNER, "gen-1", t0).unwrap();
    assert_eq!(meta_bytes, total);

    // snapshot_window clones only the trailing <= PARTIAL_WINDOW_BYTES on a 2-byte boundary.
    let (win_gen, win_total, window) = uploads
        .snapshot_window_at(OWNER, "gen-1", PARTIAL_WINDOW_BYTES, t0)
        .unwrap();
    assert_eq!(win_gen, gen1);
    assert_eq!(win_total, total);
    assert_eq!(window.len(), PARTIAL_WINDOW_BYTES);
    assert_eq!(window.len() % 2, 0);

    // Odd max_bytes is rounded down to an even 2-byte boundary.
    let (_, _, small_window) = uploads.snapshot_window_at(OWNER, "gen-1", 101, t0).unwrap();
    assert_eq!(small_window.len(), 100);

    // After TTL expiry, reusing the same upload_id at offset 0 allocates a strictly higher generation.
    let after_ttl = t0 + UPLOAD_TTL + Duration::from_secs(1);
    uploads
        .append_at(OWNER, "gen-1", 0, &encode_pcm(&[0x33_u8; 4_000]), after_ttl)
        .unwrap();
    let (gen2, new_bytes) = uploads.meta_at(OWNER, "gen-1", after_ttl).unwrap();
    assert!(gen2 > gen1, "expected gen2 ({gen2}) > gen1 ({gen1})");
    assert_eq!(new_bytes, 4_000);
}

#[test]
fn streaming_tracker_guards_against_out_of_order_regression() {
    let mut tracker = StreamingPartialTracker::new();
    let now = Instant::now();

    let h1 = tracker.record_at(OWNER, "u-reg", (1, 16_000), "hello world", "en", now);
    let h2 = tracker.record_at(
        OWNER,
        "u-reg",
        (1, 32_000),
        "hello world today",
        "en",
        now + Duration::from_millis(10),
    );
    assert_eq!(h2.stable_prefix, "hello world");
    assert_eq!(h2.processed_bytes, 32_000);

    // Out-of-order older byte offset for the same generation must NOT overwrite backwards.
    let stale_bytes = tracker.record_at(
        OWNER,
        "u-reg",
        (1, 16_000),
        "hello wor",
        "en",
        now + Duration::from_millis(20),
    );
    assert_eq!(stale_bytes, h2);

    // Equal byte offset must NOT overwrite either.
    let dup_bytes = tracker.record_at(
        OWNER,
        "u-reg",
        (1, 32_000),
        "mutated text",
        "en",
        now + Duration::from_millis(30),
    );
    assert_eq!(dup_bytes, h2);

    // Advance to generation 2, then ensure stale generation 1 cannot overwrite generation 2.
    let g2 = tracker.record_at(
        OWNER,
        "u-reg",
        (2, 16_000),
        "fresh recording",
        "en",
        now + Duration::from_millis(40),
    );
    assert_eq!(g2.text, "fresh recording");
    assert_eq!(g2.stable_prefix, "");
    assert_ne!(g2.text, h1.text);

    let stale_gen = tracker.record_at(
        OWNER,
        "u-reg",
        (1, 64_000),
        "late result from generation one",
        "en",
        now + Duration::from_millis(50),
    );
    assert_eq!(stale_gen, g2);
}

#[test]
fn reusing_upload_id_after_ttl_expiry_never_bleeds_stale_partial_state() {
    let mut uploads = AudioUploads::default();
    let mut tracker = StreamingPartialTracker::new();
    let t0 = Instant::now();

    let one_sec = constant_pcm_bytes(16_000, 1_000);
    let quarter_sec = constant_pcm_bytes(4_000, 1_000);

    // Recording #1 uploads 1 s and builds partial + stable_prefix state.
    uploads
        .append_at(OWNER, "rec-reuse", 0, &encode_pcm(&one_sec), t0)
        .unwrap();
    let (gen1, bytes1) = uploads.meta_at(OWNER, "rec-reuse", t0).unwrap();
    tracker.record_at(
        OWNER,
        "rec-reuse",
        (gen1, bytes1 as u64),
        "old recording first pass",
        "en",
        t0,
    );
    uploads
        .append_at(OWNER, "rec-reuse", bytes1 as u64, &encode_pcm(&one_sec), t0)
        .unwrap();
    let (gen1_b, bytes1_b) = uploads.meta_at(OWNER, "rec-reuse", t0).unwrap();
    assert_eq!(gen1_b, gen1);
    let old = tracker.record_at(
        OWNER,
        "rec-reuse",
        (gen1, bytes1_b as u64),
        "old recording first pass complete",
        "en",
        t0 + Duration::from_secs(1),
    );
    assert_eq!(old.stable_prefix, "old recording first pass");

    // Upload expires (or is restarted with the same upload_id at offset 0 before tracker entry expires).
    // Even if tracker entry were still alive (touched slightly later), generation mismatch & smaller byte
    // count must discard the stale entry instead of saturating_sub to 0 and returning old text!
    let t_reuse = t0 + UPLOAD_TTL + Duration::from_millis(100);
    uploads
        .append_at(OWNER, "rec-reuse", 0, &encode_pcm(&quarter_sec), t_reuse)
        .unwrap();
    let (gen2, bytes2) = uploads.meta_at(OWNER, "rec-reuse", t_reuse).unwrap();
    assert!(gen2 > gen1);

    let fresh_small = tracker
        .cached_if_fresh_at(OWNER, "rec-reuse", gen2, bytes2 as u64, t_reuse)
        .expect("quarter second of new upload returns empty cached hypothesis");
    assert_eq!(
        fresh_small,
        PartialHypothesis {
            text: String::new(),
            stable_prefix: String::new(),
            language: String::new(),
            processed_bytes: 0,
        },
        "stale partial state from expired upload must NEVER bleed into reused upload_id"
    );

    // Even when the tracker entry is NOT yet TTL-expired (touched at t0 + 10s, checked at t0 + 20s),
    // a new generation with the same upload_id must still discard the stale entry cleanly.
    let t_mid = t0 + Duration::from_secs(10);
    tracker.record_at(
        OWNER,
        "rec-same-ttl",
        (10, 32_000),
        "stale old text",
        "en",
        t_mid,
    );
    let fresh_same_ttl = tracker
        .cached_if_fresh_at(
            OWNER,
            "rec-same-ttl",
            11,
            8_000,
            t_mid + Duration::from_secs(5),
        )
        .expect("fresh generation below min delta must return empty hypothesis");
    assert_eq!(fresh_same_ttl.text, "");
    assert_eq!(fresh_same_ttl.stable_prefix, "");
    assert_eq!(fresh_same_ttl.processed_bytes, 0);
}

#[tokio::test]
async fn append_audio_at_offset_zero_clears_stale_partial_tracker_entry() {
    let (_dir, service, _engine) =
        ready_streaming_service("dictation-offset-zero-clear", &["new recording text"]);

    // Seed a stale partial entry for "reuse-id" (simulating an upload that expired without Transcribe).
    service
        .lock()
        .partials
        .record(OWNER, "reuse-id", 1, 64_000, "stale previous text", "en");
    assert_eq!(service.lock().partials.len(), 1);

    // Starting a new recording at offset 0 clears the stale partial entry.
    let quarter_sec = constant_pcm_bytes(4_000, 1_000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "reuse-id".into(),
                offset: 0,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    assert!(
        service.lock().partials.is_empty(),
        "successful AppendAudio at offset 0 must clear stale partials"
    );

    let partial = service.transcribe_partial(OWNER, "reuse-id").await.unwrap();
    assert_eq!(partial.text, "");
    assert_eq!(partial.stable_prefix, "");
    assert_eq!(partial.processed_bytes, 0);
}

struct BlockingEngine {
    started: Arc<tokio::sync::Notify>,
    release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    block_on_call: usize,
    call_count: Mutex<usize>,
    responses: Mutex<VecDeque<String>>,
}

impl BlockingEngine {
    fn new(block_on_call: usize, responses: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            started: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
            block_on_call,
            call_count: Mutex::new(0),
            responses: Mutex::new(responses.iter().map(|s| (*s).to_string()).collect()),
        })
    }

    fn unblock(&self) {
        let (lock, cvar) = &*self.release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    fn calls(&self) -> usize {
        *self.call_count.lock().unwrap()
    }
}

/// Releases a [`BlockingEngine`] when dropped, also when the test panics.
struct Unblock<'a>(&'a BlockingEngine);

impl Drop for Unblock<'_> {
    fn drop(&mut self) {
        self.0.unblock();
    }
}

impl SpeechEngine for BlockingEngine {
    fn transcribe(
        &self,
        _model: &Path,
        _samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        let language = languages.forced();
        let call_idx = {
            let mut count = self.call_count.lock().unwrap();
            *count += 1;
            *count
        };
        if call_idx == self.block_on_call {
            self.started.notify_one();
            let (lock, cvar) = &*self.release;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cvar.wait(ready).unwrap();
            }
        }
        let text = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "fallback".to_string());
        Ok(Transcription {
            text,
            language: language.unwrap_or("en").to_string(),
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn concurrent_transcribe_partial_returns_cached_immediately_without_queuing() {
    let dir = TestTempDir::new("dictation-concurrent-partial");
    let spec = ModelSpec {
        id: "test-blocking-model".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = BlockingEngine::new(2, &["first partial", "first partial second partial"]);
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());

    let clause = clause_with_pause_bytes(1_000, 500);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "conc-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&clause),
            },
        )
        .await
        .unwrap();

    // Pass #1 completes normally and populates cache.
    let p1 = service.transcribe_partial(OWNER, "conc-1").await.unwrap();
    assert_eq!(p1.text, "first partial");
    assert!(p1.processed_bytes >= 32_000);

    // Append another pause-terminated clause and also create a second upload with no cached partial yet.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "conc-1".into(),
                offset: clause.len() as u64,
                pcm_base64: encode_pcm(&clause),
            },
        )
        .await
        .unwrap();
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "conc-2".into(),
                offset: 0,
                pcm_base64: encode_pcm(&clause),
            },
        )
        .await
        .unwrap();

    // Launch pass #2 which holds `self.transcribing` and blocks inside the engine.
    let inflight = {
        let svc = service.clone();
        tokio::spawn(async move { svc.transcribe_partial(OWNER, "conc-1").await })
    };
    engine.started.notified().await;
    // A failed assertion below must not leave the engine blocked: the test would hang instead of failing.
    let release = Unblock(&engine);

    // Concurrent transcribe_partial on conc-1 must return immediately (non-blocking) with cached p1.
    let busy_cached = tokio::time::timeout(
        Duration::from_millis(200),
        service.transcribe_partial(OWNER, "conc-1"),
    )
    .await
    .expect("concurrent partial must not block on busy semaphore")
    .unwrap();
    assert_eq!(busy_cached, p1);

    // Concurrent transcribe_partial on conc-2 (no cached state yet) returns empty hypothesis immediately.
    let busy_empty = tokio::time::timeout(
        Duration::from_millis(200),
        service.transcribe_partial(OWNER, "conc-2"),
    )
    .await
    .expect("concurrent partial on fresh upload must not block")
    .unwrap();
    assert_eq!(
        busy_empty,
        PartialHypothesis {
            text: String::new(),
            stable_prefix: String::new(),
            // Nobody chose: automatic detection (row 2446), so no forced language label yet.
            language: String::new(),
            processed_bytes: 0,
        }
    );

    // Release pass #2 and verify only 2 engine invocations occurred (nothing queued).
    drop(release);
    let p2 = inflight.await.unwrap().unwrap();
    assert_eq!(p2.text, "first partial second partial");
    assert!(p2.processed_bytes > p1.processed_bytes);
    assert_eq!(engine.calls(), 2);
}

#[test]
fn barge_in_detector_preserves_speech_ended_when_onset_and_hangover_share_one_chunk() {
    let speech_frame = sine_pcm_bytes(VAD_FRAME_BYTES / 2, 12_000.0, 350.0);
    let silence_frame = vec![0_u8; VAD_FRAME_BYTES];

    // Single chunk containing 60 ms speech (3 frames = onset) + 300 ms silence (15 frames = hangover).
    let mut combined = Vec::with_capacity(VAD_FRAME_BYTES * 18);
    for _ in 0..3 {
        combined.extend_from_slice(&speech_frame);
    }
    for _ in 0..15 {
        combined.extend_from_slice(&silence_frame);
    }

    // feed_pcm_events returns both ordered transitions within the same chunk.
    let mut events_detector = BargeInDetector::new();
    assert_eq!(
        events_detector.feed_pcm_events(&combined),
        vec![BargeInEvent::SpeechOnset, BargeInEvent::SpeechEnded]
    );
    assert!(!events_detector.is_speaking());
    assert!(events_detector.feed_pcm_events(&silence_frame).is_empty());

    // feed_pcm returns SpeechOnset on the combined chunk, then defers SpeechEnded to the next silent call.
    let mut detector = BargeInDetector::new();
    assert_eq!(detector.feed_pcm(&combined), BargeInEvent::SpeechOnset);
    assert!(!detector.is_speaking());
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::SpeechEnded);
    assert!(!detector.is_speaking());
    assert_eq!(detector.feed_pcm(&silence_frame), BargeInEvent::Silent);

    // If speech starts again immediately after a combined onset+hangover chunk, clear stale pending SpeechEnded.
    detector.reset();
    assert_eq!(detector.feed_pcm(&combined), BargeInEvent::SpeechOnset);
    assert!(!detector.is_speaking());
    let mut speech_60ms = Vec::with_capacity(VAD_FRAME_BYTES * 3);
    for _ in 0..3 {
        speech_60ms.extend_from_slice(&speech_frame);
    }
    assert_eq!(detector.feed_pcm(&speech_60ms), BargeInEvent::SpeechOnset);
    assert!(detector.is_speaking());
    assert_eq!(detector.feed_pcm(&speech_frame), BargeInEvent::Speaking);
}

#[test]
fn streaming_tracker_stitches_left_edge_word_cut_mid_window_edit_and_dropped_period() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();
    let w30 = PARTIAL_WINDOW_BYTES as u64;

    // Seed an initial <= 30 s transcript and commit stable_prefix ending with a period ("partials.").
    let p1 = tracker.record_at(
        OWNER,
        "stitch-edge",
        (1, w30 - 32_000),
        "we shipped ten fixes this week for streaming dictation partials.",
        "en",
        now,
    );
    let p2 = tracker.record_at(
        OWNER,
        "stitch-edge",
        (1, w30),
        "we shipped ten fixes this week for streaming dictation partials.",
        "en",
        now,
    );
    assert_eq!(
        p2.stable_prefix,
        "we shipped ten fixes this week for streaming dictation partials."
    );
    assert_eq!(p1.text, p2.text);

    // 1. Cross 30 s with a truncated leading word ("ped" from "shipped"), a mid-window edit
    //    ("ten" -> "10"), a punctuation edit ("week" -> "week,"), AND the trailing period on
    //    "partials." dropped as speech continues. Must NOT duplicate the 30 s window!
    let p3 = tracker.record_at(
        OWNER,
        "stitch-edge",
        (1, w30 + 32_000),
        "ped 10 fixes this week, for streaming dictation partials across long recordings",
        "en",
        now,
    );
    assert_eq!(
        p3.text,
        "we shipped ten fixes this week for streaming dictation partials. across long recordings"
    );
    assert_starts_with_ci(&p3.text, &p3.stable_prefix);
    assert_eq!(
        p3.text.matches("dictation").count(),
        1,
        "must not duplicate the 30 s overlap window"
    );

    // 2. Subsequent pass confirms "across long recordings" and adds more words with another
    //    garbled left-edge cut ("xes" from "fixes") -> stable_prefix must advance past 30 s!
    let p4 = tracker.record_at(
        OWNER,
        "stitch-edge",
        (1, w30 + 64_000),
        "xes this week for streaming dictation partials across long recordings without duplicating",
        "en",
        now,
    );
    assert_eq!(
        p4.text,
        "we shipped ten fixes this week for streaming dictation partials. across long recordings without duplicating"
    );
    assert_eq!(
        p4.stable_prefix,
        "we shipped ten fixes this week for streaming dictation partials. across long recordings"
    );
    assert_starts_with_ci(&p4.text, &p4.stable_prefix);
    assert_eq!(p4.text.matches("dictation").count(), 1);
}

#[test]
fn streaming_tracker_does_not_drop_new_speech_on_common_word_collision_and_handles_revised_committed_tail(
) {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();
    let w30 = PARTIAL_WINDOW_BYTES as u64;

    // 1. Common-word collision after a >30 s pause/jump: prev_text ends with "it." and
    //    new window contains "it" in the middle — 1-word fallback must NOT scan interior
    //    words and drop "now deploy".
    let _ = tracker.record_at(
        OWNER,
        "common-word",
        (1, w30 - 32_000),
        "we fixed it.",
        "en",
        now,
    );
    let seeded = tracker.record_at(OWNER, "common-word", (1, w30), "we fixed it.", "en", now);
    assert_eq!(seeded.stable_prefix, "we fixed it.");

    let jumped = tracker.record_at(
        OWNER,
        "common-word",
        (1, w30 + 64_000),
        "now deploy it to production today",
        "en",
        now,
    );
    assert_eq!(
        jumped.text,
        "we fixed it. now deploy it to production today"
    );
    assert_starts_with_ci(&jumped.text, &jumped.stable_prefix);

    // 2. True leading-edge 1-word overlap (win_start == 0) still stitches cleanly.
    let mut edge_tracker = StreamingPartialTracker::default();
    let _ = edge_tracker.record_at(OWNER, "edge-one", (1, w30), "alpha beta gamma.", "en", now);
    let edge = edge_tracker.record_at(
        OWNER,
        "edge-one",
        (1, w30 + 32_000),
        "gamma delta epsilon",
        "en",
        now,
    );
    assert_eq!(edge.text, "alpha beta gamma. delta epsilon");

    // 3. When stable_prefix covers all of prev_text and Whisper lexically revises the final
    //    committed word ("partials" -> "partial") past 30 s, stitch without duplicating the
    //    30 s window and preserve stable_prefix intact.
    let mut rev_tracker = StreamingPartialTracker::default();
    let _ = rev_tracker.record_at(
        OWNER,
        "rev-tail",
        (1, w30 - 32_000),
        "we shipped fixes for streaming dictation partials",
        "en",
        now,
    );
    let rev_stable = rev_tracker.record_at(
        OWNER,
        "rev-tail",
        (1, w30),
        "we shipped fixes for streaming dictation partials",
        "en",
        now,
    );
    assert_eq!(
        rev_stable.stable_prefix,
        "we shipped fixes for streaming dictation partials"
    );

    let rev_next = rev_tracker.record_at(
        OWNER,
        "rev-tail",
        (1, w30 + 32_000),
        "fixes for streaming dictation partial results now",
        "en",
        now,
    );
    assert_eq!(
        rev_next.text,
        "we shipped fixes for streaming dictation partials results now"
    );
    assert_starts_with_ci(&rev_next.text, &rev_next.stable_prefix);
    assert_eq!(rev_next.text.matches("dictation").count(), 1);
}

#[test]
fn latest_at_with_stale_generation_does_not_evict_newer_generation() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();

    let gen2 = tracker.record_at(
        OWNER,
        "gen-keep",
        (2, 32_000),
        "generation two text",
        "en",
        now,
    );
    assert_eq!(gen2.text, "generation two text");

    // A stale generation-1 NoPermits check must return empty WITHOUT evicting generation 2.
    let stale = tracker.latest_at(OWNER, "gen-keep", 1, now + Duration::from_millis(5));
    assert_eq!(stale.text, "");
    assert_eq!(stale.processed_bytes, 0);

    // Generation 2 remains intact and cached.
    let still_gen2 = tracker.latest_at(OWNER, "gen-keep", 2, now + Duration::from_millis(10));
    assert_eq!(still_gen2, gen2);
}

#[test]
fn phone_turn_ends_when_louder_speech_returns_to_steady_line_noise() {
    let mut detector = BargeInDetector::for_phone_call();
    let noise = 184_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    let voice = 1036_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    // The line opens at -45 dBFS, above the initial -48 dBFS onset.
    detector.feed_pcm_events(&noise.repeat(100));
    assert!(!detector.is_speaking());
    assert_eq!(
        detector.feed_pcm_events(&voice.repeat(25)),
        [BargeInEvent::SpeechOnset]
    );
    assert_eq!(
        detector.feed_pcm_events(&noise.repeat(CALL_HANGOVER_FRAMES)),
        [BargeInEvent::SpeechEnded]
    );
    assert_eq!(detector.last_utterance_stats().unwrap().speech_frames, 25);
}

#[test]
fn sustained_quiet_voice_after_idle_keeps_its_speech_frames() {
    let mut detector = BargeInDetector::for_phone_call();
    let idle = 26_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    let voice = 260_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    assert!(detector.feed_pcm_events(&idle.repeat(50)).is_empty());
    assert_eq!(
        detector.feed_pcm_events(&voice.repeat(50)),
        [BargeInEvent::SpeechOnset]
    );
    assert_eq!(
        detector.feed_pcm_events(&idle.repeat(CALL_HANGOVER_FRAMES)),
        [BargeInEvent::SpeechEnded]
    );
    assert_eq!(detector.last_utterance_stats().unwrap().speech_frames, 50);
}

#[test]
fn row1245_phone_call_vad_keeps_540ms_pause_intact_and_endpoints_at_600ms() {
    assert_eq!(CALL_HANGOVER_FRAMES, 30);
    let mut detector = BargeInDetector::for_phone_call();
    let idle = 26_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    let voice = 1036_i16.to_le_bytes().repeat(VAD_FRAME_BYTES / 2);
    assert!(detector.feed_pcm_events(&idle.repeat(40)).is_empty());
    assert_eq!(
        detector.feed_pcm_events(&voice.repeat(15)),
        [BargeInEvent::SpeechOnset]
    );
    // 27 frames (540 ms) mid-sentence pause stays open so normal phrasing is never clipped.
    assert!(detector.feed_pcm_events(&idle.repeat(27)).is_empty());
    assert!(detector.is_speaking());
    assert!(detector.feed_pcm_events(&voice.repeat(15)).is_empty());
    // 30 frames (600 ms) trailing silence endpoints cleanly (160 ms faster than 760 ms).
    assert!(detector.feed_pcm_events(&idle.repeat(29)).is_empty());
    assert_eq!(detector.feed_pcm_events(&idle), [BargeInEvent::SpeechEnded]);
    assert_eq!(detector.last_utterance_stats().unwrap().speech_frames, 30);
}

struct SlowPartialEngine {
    fast_partials: bool,
    delay: Duration,
    calls: std::sync::atomic::AtomicUsize,
}

impl SpeechEngine for SlowPartialEngine {
    fn supports_fast_partials(&self) -> bool {
        self.fast_partials
    }

    fn transcribe(
        &self,
        model: &Path,
        _samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        assert!(model.exists());
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        Ok(Transcription {
            text: "hola mundo".into(),
            language: languages.forced().unwrap_or("en").into(),
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn slow_local_engine_skips_partials_without_consuming_upload() {
    let dir = TestTempDir::new("dictation-no-fast-partials");
    let spec = ModelSpec {
        id: "test-slow-engine".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = Arc::new(SlowPartialEngine {
        fast_partials: false,
        delay: Duration::ZERO,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());

    let one_sec = constant_pcm_bytes(16_000, 1_000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "slow-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec),
            },
        )
        .await
        .unwrap();

    let err = service
        .transcribe_partial(OWNER, "slow-1")
        .await
        .unwrap_err();
    assert_eq!(error_parts(err).0, "dictation_partial_unsupported");
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Upload remains intact so final Transcribe runs cleanly with zero partial stall.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "slow-1".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "hola mundo");
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn slow_partial_decode_pauses_further_partials_for_upload_and_short_audio() {
    let dir = TestTempDir::new("dictation-slow-partial-breaker");
    let spec = ModelSpec {
        id: "test-timed-engine".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = Arc::new(SlowPartialEngine {
        fast_partials: true,
        delay: Duration::from_millis(25),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    service.set_partial_slow_threshold(Duration::from_millis(10));

    // 1. A slow partial on a long (> 3 s) upload pauses partials for THAT upload only.
    let four_sec = clause_with_pause_bytes(4_000, 500);
    let half_sec = clause_with_pause_bytes(1_000, 500);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "long-u".into(),
                offset: 0,
                pcm_base64: encode_pcm(&four_sec),
            },
        )
        .await
        .unwrap();
    let first = service.transcribe_partial(OWNER, "long-u").await.unwrap();
    assert_eq!(first.text, "hola mundo");
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "long-u".into(),
                offset: four_sec.len() as u64,
                pcm_base64: encode_pcm(&half_sec),
            },
        )
        .await
        .unwrap();
    let err = service
        .transcribe_partial(OWNER, "long-u")
        .await
        .unwrap_err();
    assert_eq!(error_parts(err).0, "dictation_partial_unsupported");
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 2. A fresh short (1 s <= 3 s) upload STILL runs partials (long upload did not poison the host),
    //    and two consecutive slow warm short uploads trip the host-wide pause so subsequent uploads
    //    pause without running another decode.
    let one_sec = clause_with_pause_bytes(1_000, 500);
    for (id, expected_calls) in [("short-u1", 2), ("short-u2", 3)] {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: id.into(),
                    offset: 0,
                    pcm_base64: encode_pcm(&one_sec),
                },
            )
            .await
            .unwrap();
        let short_first = service.transcribe_partial(OWNER, id).await.unwrap();
        assert_eq!(short_first.text, "hola mundo");
        assert_eq!(
            engine.calls.load(std::sync::atomic::Ordering::SeqCst),
            expected_calls
        );
    }

    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "short-u3".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec),
            },
        )
        .await
        .unwrap();
    let host_slow_err = service
        .transcribe_partial(OWNER, "short-u3")
        .await
        .unwrap_err();
    assert_eq!(
        error_parts(host_slow_err).0,
        "dictation_partial_unsupported"
    );
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 3);

    // Final Transcribe on short-u3 still succeeds without losing audio.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "short-u3".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "hola mundo");
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 4);
}

struct ColdThenWarmEngine {
    loaded: std::sync::atomic::AtomicBool,
    cold_delay: Duration,
    calls: std::sync::atomic::AtomicUsize,
}

impl SpeechEngine for ColdThenWarmEngine {
    fn is_loaded(&self) -> bool {
        self.loaded.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn transcribe(
        &self,
        model: &Path,
        _samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        assert!(model.exists());
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !self.loaded.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(self.cold_delay);
        }
        Ok(Transcription {
            text: "hola mundo".into(),
            language: languages.forced().unwrap_or("en").into(),
        })
    }

    fn release(&self) {
        self.loaded
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn cold_model_load_does_not_trip_host_wide_partial_breaker() {
    let dir = TestTempDir::new("dictation-cold-load-partial");
    let spec = ModelSpec {
        id: "test-cold-warm-engine".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = Arc::new(ColdThenWarmEngine {
        loaded: std::sync::atomic::AtomicBool::new(false),
        cold_delay: Duration::from_millis(25),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    service.set_partial_slow_threshold(Duration::from_millis(10));

    let one_sec = clause_with_pause_bytes(1_000, 500);
    let half_sec = clause_with_pause_bytes(1_000, 500);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "cold-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec),
            },
        )
        .await
        .unwrap();

    // First partial pays the cold load (> threshold): succeeds and pauses partials for THIS upload.
    let cold_first = service.transcribe_partial(OWNER, "cold-1").await.unwrap();
    assert_eq!(cold_first.text, "hola mundo");
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "cold-1".into(),
                offset: one_sec.len() as u64,
                pcm_base64: encode_pcm(&half_sec),
            },
        )
        .await
        .unwrap();
    let cold_second = service
        .transcribe_partial(OWNER, "cold-1")
        .await
        .unwrap_err();
    assert_eq!(error_parts(cold_second).0, "dictation_partial_unsupported");

    // Next upload runs while the engine is warm: must STILL get live partials (not 5-min paused).
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "warm-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec),
            },
        )
        .await
        .unwrap();
    let warm = service.transcribe_partial(OWNER, "warm-1").await.unwrap();
    assert_eq!(warm.text, "hola mundo");
    assert_eq!(engine.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn streaming_tracker_prevents_clause_repetition_across_jittered_30s_window_passes() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();
    let w30 = PARTIAL_WINDOW_BYTES as u64;

    // Seed <= 30 s multi-clause transcript and commit stable_prefix.
    let base = "First we checked the room. Again, he's ready to sleep. Just 15 minutes first.";
    let _ = tracker.record_at(OWNER, "repeat-30s", (1, w30 - 32_000), base, "en", now);
    let seeded = tracker.record_at(OWNER, "repeat-30s", (1, w30), base, "en", now);
    assert_eq!(seeded.stable_prefix, base);

    // Four consecutive >30 s rolling window passes where Whisper jitters punctuation and
    // expands/revises the 3-word tail ("15 minutes first." -> "a 15 minute nap.") so 3+ words
    // follow the 4-word contiguous anchor "ready to sleep just". Must NEVER repeat the block.
    let jittered_passes = [
        "Again. Is ready to sleep? Just a 15 minute nap.",
        "Again, he is ready to sleep. Just a fifteen minute nap.",
        "Again. Is ready to sleep? Just 15 minutes first.",
        "Again, he's ready to sleep? Just a 15 minute nap. Then we head out to the airport.",
    ];
    let mut last = seeded;
    for (idx, window_text) in jittered_passes.iter().enumerate() {
        let bytes = w30 + ((idx as u64 + 1) * 32_000);
        last = tracker.record_at(OWNER, "repeat-30s", (1, bytes), window_text, "en", now);
        assert_starts_with_ci(&last.text, &last.stable_prefix);
        assert_eq!(
            last.text.to_lowercase().matches("ready to sleep").count(),
            1,
            "pass {idx} repeated clause in {:?}",
            last.text
        );
        assert!(
            !last.text.to_lowercase().contains("first. nap"),
            "pass {idx} leaked revised tail word 'nap' into {:?}",
            last.text
        );
    }
    assert_eq!(
        last.text,
        "First we checked the room. Again, he's ready to sleep. Just 15 minutes first. Then we head out to the airport."
    );
}

#[test]
fn streaming_tracker_aligns_heavily_jittered_30s_window_without_breaking_new_speech_jump() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();
    let w30 = PARTIAL_WINDOW_BYTES as u64;

    let initial = "Again, he's ready to sleep. Just 15 minutes first.";
    let _ = tracker.record_at(OWNER, "heavy-jitter", (1, w30 - 32_000), initial, "en", now);
    let seeded = tracker.record_at(OWNER, "heavy-jitter", (1, w30), initial, "en", now);
    assert_eq!(seeded.stable_prefix, initial);

    // Every adjacent word pair is broken ("he's" -> "he is", "to" -> "for", "15" -> "fifteen"),
    // leaving zero 2-word contiguous match, yet the ordered words clearly overlap the same window.
    let jittered = tracker.record_at(
        OWNER,
        "heavy-jitter",
        (1, w30 + 32_000),
        "Again? He is ready for sleep, just a fifteen minute nap. Morning arrives soon.",
        "en",
        now,
    );
    assert_starts_with_ci(&jittered.text, &jittered.stable_prefix);
    assert_eq!(
        jittered.text.to_lowercase().matches("ready").count(),
        1,
        "heavily jittered window must not duplicate: {:?}",
        jittered.text
    );
    assert!(
        jittered.text.ends_with("Morning arrives soon."),
        "new speech after jittered tail must be preserved: {:?}",
        jittered.text
    );

    // A genuine >30 s jump to unrelated new speech must still append all new words.
    let jumped = tracker.record_at(
        OWNER,
        "heavy-jitter",
        (1, w30 + 96_000),
        "completely unrelated new topic now",
        "en",
        now,
    );
    assert_starts_with_ci(&jumped.text, &jumped.stable_prefix);
    assert!(
        jumped.text.ends_with("completely unrelated new topic now"),
        "new speech after long pause must not be dropped: {:?}",
        jumped.text
    );
}

#[test]
fn ensure_starts_with_stable_aligns_word_shifts_and_punctuation_jitter_under_30s() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();

    let base = "Again, he's ready to sleep. Just 15 minutes first.";
    let _ = tracker.record_at(OWNER, "shift-u30", (1, 32_000), base, "en", now);
    let seeded = tracker.record_at(OWNER, "shift-u30", (1, 64_000), base, "en", now);
    assert_eq!(seeded.stable_prefix, base);

    // Whisper expands "he's" -> "he is really" (+2 words) and jitters punctuation while adding
    // a new clause under 30 s. Blind slicing at stable_words.len() would replay "minutes first.".
    let shifted = tracker.record_at(
        OWNER,
        "shift-u30",
        (1, 96_000),
        "Again. He is really ready to sleep? Just 15 minutes first. Then we leave.",
        "en",
        now,
    );
    assert_eq!(
        shifted.text,
        "Again, he's ready to sleep. Just 15 minutes first. Then we leave."
    );
    assert_starts_with_ci(&shifted.text, &shifted.stable_prefix);

    // A confirming pass with punctuation jitter in the prefix must still advance stable_prefix.
    let confirmed = tracker.record_at(
        OWNER,
        "shift-u30",
        (1, 128_000),
        "Again. He is really ready to sleep? Just 15 minutes first. Then we leave soon.",
        "en",
        now,
    );
    assert_eq!(
        confirmed.text,
        "Again, he's ready to sleep. Just 15 minutes first. Then we leave soon."
    );
    assert_eq!(
        confirmed.stable_prefix,
        "Again, he's ready to sleep. Just 15 minutes first. Then we leave"
    );
    assert_starts_with_ci(&confirmed.text, &confirmed.stable_prefix);
}

#[test]
fn ordered_subsequence_keeps_dense_anchor_when_tail_word_recurs_in_new_speech() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();
    let w30 = PARTIAL_WINDOW_BYTES as u64;

    let initial = "Ready to sleep in the";
    let _ = tracker.record_at(
        OWNER,
        "lcs-tail-word",
        (1, w30 - 32_000),
        initial,
        "en",
        now,
    );
    let seeded = tracker.record_at(OWNER, "lcs-tail-word", (1, w30), initial, "en", now);
    assert_eq!(seeded.stable_prefix, initial);

    // Zero 2-word contiguous match, and final token "the" recurs later in new speech.
    // The dense 3-word match ("ready", "sleep", "the" ending at word 5) must NOT be clobbered
    // by the later sparse match ending at word 11.
    let next = tracker.record_at(
        OWNER,
        "lcs-tail-word",
        (1, w30 + 32_000),
        "Ready for sleep on the bed now we go to the park",
        "en",
        now,
    );
    assert_eq!(next.text, "Ready to sleep in the bed now we go to the park");
    assert_starts_with_ci(&next.text, &next.stable_prefix);
}

#[test]
fn ensure_starts_with_stable_prefers_anchor_near_prefix_over_repeated_phrase_in_new_clause() {
    let mut tracker = StreamingPartialTracker::default();
    let now = Instant::now();

    let base = "I think we should go now";
    let _ = tracker.record_at(OWNER, "near-anchor", (1, 32_000), base, "en", now);
    let seeded = tracker.record_at(OWNER, "near-anchor", (1, 64_000), base, "en", now);
    assert_eq!(seeded.stable_prefix, base);

    // Prefix shifts by +1 word and revises "think"->"thought" + "now"->"today", while the user
    // intentionally repeats "we should go" in the new clause. Alignment must lock onto the
    // occurrence near anchor=2, not the later repetition in the new clause.
    let next = tracker.record_at(
        OWNER,
        "near-anchor",
        (1, 96_000),
        "Well I thought we should go today and we should go home",
        "en",
        now,
    );
    assert_eq!(next.text, "I think we should go now and we should go home");
    assert_starts_with_ci(&next.text, &next.stable_prefix);
}

fn phone_mic_tone_frame(freq_hz: f64, db: f64) -> Vec<u8> {
    let amp = 10.0_f64.powf(db / 20.0) * 32_768.0 * std::f64::consts::SQRT_2;
    let mut pcm = Vec::with_capacity(VAD_FRAME_BYTES);
    for k in 0..VAD_FRAME_BYTES / 2 {
        let s = (amp * (2.0 * std::f64::consts::PI * freq_hz * k as f64 / 16_000.0).sin())
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    pcm
}

fn phone_mic_room_pcm(n_frames: usize, dc_hum_db: f64, voice_noise_db: f64, seed: u64) -> Vec<u8> {
    let n_samples = n_frames * (VAD_FRAME_BYTES / 2);
    let mut state = seed.max(1);
    let (mut b0, mut b1) = (0.0_f64, 0.0_f64);
    let mut pink = Vec::with_capacity(n_samples);
    for _ in 0..n_samples {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let w = ((state >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0;
        b0 = 0.99 * b0 + w * 0.05;
        b1 = 0.85 * b1 + w * 0.15;
        pink.push(b0 + b1 + w * 0.1);
    }
    let pink_rms = (pink.iter().map(|v| v * v).sum::<f64>() / n_samples.max(1) as f64).sqrt();
    let pink_scale = (10.0_f64.powf(voice_noise_db / 20.0) * 32_768.0) / pink_rms.max(1e-9);
    let hum_amp = 10.0_f64.powf(dc_hum_db / 20.0) * 32_768.0;
    let mut pcm = Vec::with_capacity(n_samples * 2);
    for (i, p) in pink.into_iter().enumerate() {
        let hum =
            hum_amp * (0.7 + 0.7 * (2.0 * std::f64::consts::PI * 50.0 * i as f64 / 16_000.0).sin());
        let s = (hum + p * pink_scale)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    pcm
}

#[test]
fn phone_mic_vad_strips_dc_and_50hz_rumble_and_ignores_startup_zeros_and_ramp() {
    // C1 + C2: 60 ms digital zeros + 80 ms ADC ramp (-90, -84, -78, -70 dBFS)
    // followed by 3 s of Mic1 room (-62.3 dBFS DC+50 Hz hum, -71 dBFS voice-band pink noise).
    let mut vad = BargeInDetector::for_phone_mic();
    for _ in 0..3 {
        assert_eq!(
            vad.feed_pcm(&vec![0u8; VAD_FRAME_BYTES]),
            BargeInEvent::Silent
        );
    }
    for db in [-90.0, -84.0, -78.0, -70.0] {
        assert_eq!(
            vad.feed_pcm(&phone_mic_tone_frame(1000.0, db)),
            BargeInEvent::Silent
        );
    }
    let room = phone_mic_room_pcm(150, -62.3, -71.0, 0xA101);
    for frame in room.as_chunks::<VAD_FRAME_BYTES>().0 {
        let ev = vad.feed_pcm(frame);
        assert_eq!(
            ev,
            BargeInEvent::Silent,
            "Mic1 quiet room must never false-trigger after startup zeros/ramp (floor={}, onset={})",
            vad.noise_floor_dbfs(),
            vad.onset_threshold_dbfs()
        );
    }
    assert!(
        vad.noise_floor_dbfs() < -68.0,
        "high-pass must strip -62.3 dBFS DC+50Hz hum down near -71 dBFS voice floor, got {}",
        vad.noise_floor_dbfs()
    );
    // Quiet 1 m speech (-55 dBFS at 1 kHz) must trigger onset promptly while for_phone_call stays silent.
    let quiet_speech = phone_mic_tone_frame(1000.0, -55.0);
    let mut call_vad = BargeInDetector::for_phone_call();
    for frame in room.as_chunks::<VAD_FRAME_BYTES>().0 {
        let _ = call_vad.feed_pcm(frame);
    }
    let mut mic_onset = false;
    let mut call_onset = false;
    for _ in 0..8 {
        if vad.feed_pcm(&quiet_speech) == BargeInEvent::SpeechOnset {
            mic_onset = true;
        }
        if call_vad.feed_pcm(&quiet_speech) == BargeInEvent::SpeechOnset {
            call_onset = true;
        }
    }
    assert!(
        mic_onset,
        "for_phone_mic must detect -55 dBFS speech over Mic1 DC/hum room"
    );
    assert!(
        !call_onset,
        "for_phone_call bounds must remain unchanged (-48 dBFS clamp)"
    );
}

#[test]
fn phone_mic_vad_recovers_when_room_noise_jumps_to_straddle_continue_threshold() {
    // C3: 2 s quiet room (-71 voice / -62.3 DC) -> 1.6 s speech (-46 dBFS) -> room jumps +7 dB
    // (-64 voice / -56 DC, straddling continue_threshold ~-65 dBFS). Must recover and end cleanly.
    let mut vad = BargeInDetector::for_phone_mic();
    let quiet = phone_mic_room_pcm(100, -62.3, -71.0, 0xC311);
    for frame in quiet.as_chunks::<VAD_FRAME_BYTES>().0 {
        assert_eq!(vad.feed_pcm(frame), BargeInEvent::Silent);
    }
    let speech = phone_mic_tone_frame(900.0, -46.0);
    let mut saw_onset = false;
    for _ in 0..80 {
        if vad.feed_pcm(&speech) == BargeInEvent::SpeechOnset {
            saw_onset = true;
        }
    }
    assert!(saw_onset);

    let louder_room = phone_mic_room_pcm(250, -56.0, -64.0, 0xC312);
    let mut ended_at = None;
    for (idx, frame) in louder_room
        .as_chunks::<VAD_FRAME_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        if vad.feed_pcm(frame) == BargeInEvent::SpeechEnded {
            ended_at = Some(idx);
            break;
        }
    }
    assert!(
        ended_at.is_some_and(|idx| idx < 220),
        "straddling room jump must recover and end within ~4.4 s instead of deadlocking 30 s: ended_at={ended_at:?}, floor={}",
        vad.noise_floor_dbfs()
    );
}

#[test]
fn phone_mic_vad_zero_false_starts_across_10_minutes_of_mic1_noise() {
    for (seed, dc_db, voice_db) in [
        (0x101, -62.3, -71.0),
        (0x102, -56.0, -62.0),
        (0x103, -50.0, -55.0),
    ] {
        let mut vad = BargeInDetector::for_phone_mic();
        let noise = phone_mic_room_pcm(30_000, dc_db, voice_db, seed); // 10 minutes
        let mut false_utterances = 0usize;
        for frame in noise.as_chunks::<VAD_FRAME_BYTES>().0 {
            if vad.feed_pcm(frame) == BargeInEvent::SpeechEnded
                && vad
                    .last_utterance_stats()
                    .is_some_and(|s| s.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES)
            {
                false_utterances += 1;
            }
        }
        assert_eq!(
            false_utterances, 0,
            "10 min Mic1 noise (dc={dc_db}, voice={voice_db}) must have 0 false utterances"
        );
    }
}

#[test]
fn phone_mic_vad_settles_in_ultra_quiet_bedroom_and_hears_short_1m_speech() {
    // Regression for review P2 #2: -78 dBFS pink noise measures <= -82 dBFS post-HPF.
    // Warmup must stay bounded so noise_floor_dbfs settles instead of freezing at -48 dBFS.
    let mut vad = BargeInDetector::for_phone_mic();
    for _ in 0..3 {
        assert_eq!(
            vad.feed_pcm(&vec![0u8; VAD_FRAME_BYTES]),
            BargeInEvent::Silent
        );
    }
    let bedroom = phone_mic_room_pcm(40, -70.0, -78.0, 0xB301);
    for frame in bedroom.as_chunks::<VAD_FRAME_BYTES>().0 {
        assert_eq!(vad.feed_pcm(frame), BargeInEvent::Silent);
    }
    assert!(
        vad.noise_floor_dbfs() < -72.0,
        "ultra-quiet room must settle below -72 dBFS after bounded warmup, got {}",
        vad.noise_floor_dbfs()
    );
    // Even a short 600 ms command at -50 dBFS must trigger SpeechOnset promptly.
    let speech = phone_mic_tone_frame(950.0, -50.0);
    let mut saw_onset = false;
    for _ in 0..30 {
        if vad.feed_pcm(&speech) == BargeInEvent::SpeechOnset {
            saw_onset = true;
            break;
        }
    }
    assert!(
        saw_onset,
        "short -50 dBFS command in -78 dBFS bedroom must trigger SpeechOnset (floor={}, onset={})",
        vad.noise_floor_dbfs(),
        vad.onset_threshold_dbfs()
    );
}

#[test]
fn phone_mic_vad_adc_ramp_into_louder_rooms_never_false_triggers_utterance() {
    // Regression for review P2 #3: startup zeros + 4/5-frame ADC ramp into -50/-45/-40 dBFS
    // voice-band rooms must not plunge floor or emit a false >=12-frame utterance.
    for (seed, dc_db, voice_db) in [
        (0xD101, -46.0, -50.0),
        (0xD102, -41.0, -45.0),
        (0xD103, -38.0, -40.0),
    ] {
        let mut vad = BargeInDetector::for_phone_mic();
        for _ in 0..3 {
            let _ = vad.feed_pcm(&vec![0u8; VAD_FRAME_BYTES]);
        }
        for db in [-90.0, -84.0, -78.0, -70.0, -60.0] {
            let _ = vad.feed_pcm(&phone_mic_tone_frame(1000.0, db));
        }
        let room = phone_mic_room_pcm(250, dc_db, voice_db, seed); // 5 seconds
        let mut false_utterances = 0usize;
        for frame in room.as_chunks::<VAD_FRAME_BYTES>().0 {
            if vad.feed_pcm(frame) == BargeInEvent::SpeechEnded
                && vad
                    .last_utterance_stats()
                    .is_some_and(|s| s.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES)
            {
                false_utterances += 1;
            }
        }
        assert_eq!(
            false_utterances, 0,
            "ADC ramp into ({dc_db}, {voice_db}) dBFS room must not emit a false utterance (floor={}, onset={})",
            vad.noise_floor_dbfs(),
            vad.onset_threshold_dbfs()
        );
    }
}

#[test]
fn hey_phone_seeded_detector_hears_quiet_54db_speech_while_calls_keep_48db_floor() {
    // Port of efa2d02bad33: seeding a detector from a live quiet-room pre-wake floor (-65 dBFS)
    // lowers Hey-phone onset/continue floors to -56.0/-59.5 dBFS so quiet -54 dBFS 1 m speech
    // triggers immediately at byte 0, while unseeded phone-call detectors keep -48.0/-51.5 dBFS.
    let unseeded_call = BargeInDetector::for_phone_call();
    assert_eq!(unseeded_call.onset_threshold_dbfs(), -48.0);
    assert_eq!(unseeded_call.continue_threshold_dbfs(), -51.5);
    assert!(!unseeded_call.observed_idle());

    let mut seeded_call = BargeInDetector::for_phone_call().with_initial_noise_floor(-65.0);
    assert!(seeded_call.observed_idle());
    assert_eq!(seeded_call.onset_threshold_dbfs(), -56.0);
    assert_eq!(seeded_call.continue_threshold_dbfs(), -59.5);
    let quiet_speech = phone_mic_tone_frame(700.0, -54.0);
    let mut saw_onset = false;
    for _ in 0..super::CALL_MIN_SPEECH_FRAMES + 2 {
        if seeded_call.feed_pcm(&quiet_speech) == BargeInEvent::SpeechOnset {
            saw_onset = true;
            break;
        }
    }
    assert!(
        saw_onset,
        "seeded Hey phone detector must detect -54 dBFS quiet speech"
    );

    let mut seeded_mic = BargeInDetector::for_phone_mic().with_initial_noise_floor(-65.0);
    assert!(seeded_mic.observed_idle());
    let mut mic_onset = false;
    for _ in 0..super::CALL_MIN_SPEECH_FRAMES + 2 {
        if seeded_mic.feed_pcm(&quiet_speech) == BargeInEvent::SpeechOnset {
            mic_onset = true;
            break;
        }
    }
    assert!(
        mic_onset,
        "seeded phone-mic detector must detect -54 dBFS speech starting at byte 0 without startup warmup loss"
    );
}

#[test]
fn part3a_pause_commit_cuts_only_at_450ms_pause_and_never_by_clock() {
    let speech_1s = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    let silence_400ms = vec![0u8; 16_000 * 2 * 400 / 1000];
    let silence_500ms = vec![0u8; 16_000 * 2 * 500 / 1000];

    // 1. Continuous 15 s speech with ZERO pauses must NEVER be cut by a clock (no forced 10 s cut).
    let continuous_15s = sine_pcm_bytes(16_000 * 15, 8_000.0, 440.0);
    assert_eq!(
        super::audio::find_pause_commit_cut(&continuous_15s),
        None,
        "continuous speech with no pause must never be cut by a clock"
    );

    // 2. A short 400 ms pause (< 450 ms) must NOT trigger a cut.
    let mut short_pause = Vec::new();
    short_pause.extend_from_slice(&speech_1s);
    short_pause.extend_from_slice(&silence_400ms);
    short_pause.extend_from_slice(&speech_1s);
    assert_eq!(
        super::audio::find_pause_commit_cut(&short_pause),
        None,
        "400 ms dip (< 450 ms) must not cut a sentence"
    );

    // 3. A real 500 ms pause (>= 450 ms) after speech cuts cleanly inside the silence pause.
    let mut real_pause = Vec::new();
    real_pause.extend_from_slice(&speech_1s);
    real_pause.extend_from_slice(&silence_500ms);
    let cut = super::audio::find_pause_commit_cut(&real_pause)
        .expect("500 ms pause after 1 s speech must yield a pause cut");
    assert_eq!(cut % 2, 0, "cut must stay 2-byte PCM16 aligned");
    assert!(
        cut >= speech_1s.len() && cut <= real_pause.len(),
        "cut {cut} must lie strictly inside the trailing 500 ms silence [{}, {}]",
        speech_1s.len(),
        real_pause.len()
    );
}

#[tokio::test]
async fn part3a_local_streaming_rehears_provisional_tail_with_context_and_restores_period_on_stop()
{
    // Pause 1 decodes piece 1 provisionally with tentative trailing '.' withheld while listening;
    // Stop decodes [piece 1 context + uncommitted tail] TOGETHER so cross-pause words, numbers,
    // and punctuation have context on both sides, and restores the final period.
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-part3a-context-stop",
        &[
            "first clause.",
            "second clause preview",
            "first clause. second clause.",
        ],
    );

    let speech_1s = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    let silence_500ms = vec![0u8; 16_000 * 2 * 500 / 1000];
    let mut piece1 = Vec::new();
    piece1.extend_from_slice(&speech_1s);
    piece1.extend_from_slice(&silence_500ms);

    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "p3a-1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&piece1),
            },
        )
        .await
        .unwrap();

    // Pause >= 450 ms decodes piece 1 provisionally and withholds tentative trailing '.'.
    let partial1 = service.transcribe_partial(OWNER, "p3a-1").await.unwrap();
    assert_eq!(
        partial1.text, "first clause",
        "tentative piece-end period must be withheld while listening"
    );
    assert_eq!(partial1.stable_prefix, "first clause");
    assert_eq!(engine.calls().len(), 1);
    let piece1_committed_bytes = partial1.processed_bytes as usize;
    assert!(piece1_committed_bytes >= speech_1s.len());

    // Appending 1 s of continuous speech (no second pause yet) runs one non-committing open
    // preview pass without flashing single-pass tokens or advancing committed_bytes.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "p3a-1".into(),
                offset: piece1.len() as u64,
                pcm_base64: encode_pcm(&speech_1s),
            },
        )
        .await
        .unwrap();
    let partial2 = service.transcribe_partial(OWNER, "p3a-1").await.unwrap();
    assert_eq!(partial2.text, "first clause");
    assert_eq!(partial2.processed_bytes as usize, piece1_committed_bytes);
    assert_eq!(
        engine.calls().len(),
        2,
        "continuous >= 1 s speech runs a single non-committing open-clause preview pass"
    );

    // Stop decodes [provisional piece 1 context + uncommitted tail] TOGETHER and restores final '.'.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "p3a-1".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "first clause. second clause.");
    let calls = engine.calls();
    assert_eq!(
        calls.len(),
        3,
        "must decode piece 1 once, open preview once, and [context + tail] once on Stop"
    );
    let total_bytes = piece1.len() + speech_1s.len();
    assert_eq!(
        calls[2].0,
        total_bytes / 2 + 2 * super::WHISPER_PAD_SAMPLES,
        "Stop must hear provisional piece 1 together with the uncommitted tail"
    );
}

#[tokio::test]
async fn part3a_no_pause_decodes_full_recording_on_stop_without_losing_words() {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-part3a-no-pause",
        &[
            "continuous utterance with zero pauses",
            "continuous utterance with zero pauses",
        ],
    );
    let speech_5s = sine_pcm_bytes(16_000 * 5, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "p3a-nopause".into(),
                offset: 0,
                pcm_base64: encode_pcm(&speech_5s),
            },
        )
        .await
        .unwrap();

    // First single-pass open preview without a pause shows tentative text while keeping
    // stable_prefix empty and committed bytes at 0 (never commits tentative words).
    let p = service
        .transcribe_partial(OWNER, "p3a-nopause")
        .await
        .unwrap();
    assert_eq!(p.text, "continuous utterance with zero pauses");
    assert_eq!(p.stable_prefix, "");
    assert_eq!(p.processed_bytes, 0);
    assert_eq!(engine.calls().len(), 1);

    // Stop decodes the entire 5 s recording intact with zero words lost.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "p3a-nopause".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "continuous utterance with zero pauses");
    assert_eq!(engine.calls().len(), 2);
    assert_eq!(
        engine.calls()[1].0,
        speech_5s.len() / 2 + 2 * super::WHISPER_PAD_SAMPLES
    );
}

#[tokio::test]
async fn part3a_stop_after_committed_pause_on_trailing_silence_skips_extra_decode_and_restores_period(
) {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-part3a-silent-tail",
        &["already committed clause."],
    );
    let speech_1s = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    let silence_600ms = vec![0u8; 16_000 * 2 * 600 / 1000];
    let mut pcm = Vec::new();
    pcm.extend_from_slice(&speech_1s);
    pcm.extend_from_slice(&silence_600ms);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "p3a-silent-tail".into(),
                offset: 0,
                pcm_base64: encode_pcm(&pcm),
            },
        )
        .await
        .unwrap();

    // While listening, tentative trailing '.' is withheld.
    let p = service
        .transcribe_partial(OWNER, "p3a-silent-tail")
        .await
        .unwrap();
    assert_eq!(p.text, "already committed clause");
    assert_eq!(engine.calls().len(), 1);

    // Stop immediately on trailing silence skips extra STT AND restores the withheld full stop.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "p3a-silent-tail".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(
        text, "already committed clause.",
        "withheld full stop must be restored after Stop without needing an extra decode"
    );
    assert_eq!(
        engine.calls().len(),
        1,
        "trailing silence after committed pause needs no Stop decode"
    );
}

#[test]
fn part3a_finds_pause_after_long_continuous_clause_and_adapts_at_300ms_never_on_120ms_breaths() {
    // 1. 8 s continuous speech + 500 ms pause: detected cleanly.
    let speech_8s = sine_pcm_bytes(16_000 * 8, 8_000.0, 440.0);
    let pause_500ms = vec![0u8; 16_000 * 2 * 500 / 1000];
    let mut pcm = Vec::with_capacity(speech_8s.len() + pause_500ms.len());
    pcm.extend_from_slice(&speech_8s);
    pcm.extend_from_slice(&pause_500ms);
    let cut = super::audio::find_pause_commit_cut(&pcm)
        .expect("500 ms pause after 8 s continuous speech must be detected");
    assert!(cut >= speech_8s.len() && cut <= pcm.len());

    // 2. 120 ms micro-breaths across 6 s of continuous speech: NEVER cut (0 mid-breath splits).
    let speech_1_5s = sine_pcm_bytes(16_000 * 3 / 2, 8_000.0, 440.0);
    let breath_120ms = vec![0u8; 16_000 * 2 * 120 / 1000];
    let mut nopause = Vec::new();
    for _ in 0..4 {
        nopause.extend_from_slice(&speech_1_5s);
        nopause.extend_from_slice(&breath_120ms);
    }
    assert_eq!(
        super::audio::find_pause_commit_cut(&nopause),
        None,
        "120 ms micro-breaths must never trigger a pause cut even past 3.5 s"
    );

    // 3. 350 ms clause pause after 4.0 s (> 3.5 s adaptive threshold): cuts cleanly inside pause.
    let speech_4s = sine_pcm_bytes(16_000 * 4, 8_000.0, 440.0);
    let pause_350ms = vec![0u8; 16_000 * 2 * 350 / 1000];
    let mut long_adaptive = Vec::new();
    long_adaptive.extend_from_slice(&speech_4s);
    long_adaptive.extend_from_slice(&pause_350ms);
    let adaptive_cut = super::audio::find_pause_commit_cut(&long_adaptive)
        .expect("350 ms pause after > 3.5 s continuous speech must cut cleanly");
    assert!(adaptive_cut >= speech_4s.len() && adaptive_cut <= long_adaptive.len());

    // 4. Same 350 ms dip after short 1.5 s speech (<= 3.5 s): NOT cut (>= 450 ms still required).
    let mut short_dip = Vec::new();
    short_dip.extend_from_slice(&speech_1_5s);
    short_dip.extend_from_slice(&pause_350ms);
    assert_eq!(
        super::audio::find_pause_commit_cut(&short_dip),
        None,
        "350 ms dip inside short <= 3.5 s speech must not cut prematurely"
    );

    // 5. Very quiet speech (-42 dBFS, amplitude ~368) with 700 ms pause: detected and passes speech gate.
    let quiet_1s = sine_pcm_bytes(16_000, 368.0, 440.0);
    let pause_700ms = vec![0u8; 16_000 * 2 * 700 / 1000];
    let mut quiet = Vec::new();
    quiet.extend_from_slice(&quiet_1s);
    quiet.extend_from_slice(&pause_700ms);
    assert!(
        super::engine::has_local_speech_pcm(&quiet),
        "-42 dBFS quiet speech must pass local speech detection"
    );
    let quiet_cut = super::audio::find_pause_commit_cut(&quiet)
        .expect("700 ms pause after -42 dBFS quiet speech must be detected");
    assert!(quiet_cut >= quiet_1s.len() && quiet_cut <= quiet.len());
}

fn count_doubled_words(text: &str) -> usize {
    let toks: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    toks.windows(2).filter(|pair| pair[0] == pair[1]).count()
}

#[test]
fn part3a_confirmed_words_never_change_and_word_start_timestamp_keeps_trailing_period_across_pause()
{
    use super::engine::TimedWord;

    let mut tracker = StreamingPartialTracker::new();
    let p1_pcm = vec![1u8; 16_000 * 2 * 246 / 100]; // 2.46 s
    let p2_pcm = vec![2u8; 16_000 * 2 * 258 / 100]; // 2.58 s
    let p3_pcm = vec![3u8; 16_000 * 2 * 304 / 100]; // 3.04 s

    // Pause 0: piece 1 provisional (tentative trailing '.' withheld).
    let h1 = tracker.record_context_piece(
        OWNER,
        "timed-confirm",
        1,
        0,
        p1_pcm.len() as u64,
        p1_pcm.len() as u64,
        0,
        false,
        &p1_pcm,
        "First note about the schedule.",
        &[
            TimedWord {
                text: "First".into(),
                start_secs: 0.24,
                end_secs: 0.24,
            },
            TimedWord {
                text: "note".into(),
                start_secs: 0.80,
                end_secs: 0.80,
            },
            TimedWord {
                text: "about".into(),
                start_secs: 1.28,
                end_secs: 1.28,
            },
            TimedWord {
                text: "the".into(),
                start_secs: 1.44,
                end_secs: 1.44,
            },
            TimedWord {
                text: "schedule.".into(),
                start_secs: 1.68,
                end_secs: 1.68,
            },
        ],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h1.text, "First note about the schedule");

    // Pause 1: [p1 + p2] heard together. Notice "build." starts at 4.30 s (in p2), while
    // "schedule." started at 1.68 s (< cut_s = 2.46 s) even if its '.' emitted during silence!
    let h2 = tracker.record_context_piece(
        OWNER,
        "timed-confirm",
        1,
        p1_pcm.len() as u64,
        (p1_pcm.len() + p2_pcm.len()) as u64,
        (p1_pcm.len() + p2_pcm.len()) as u64,
        p1_pcm.len(),
        false,
        &p2_pcm,
        "First note about the schedule. Second note about the build.",
        &[
            TimedWord {
                text: "First".into(),
                start_secs: 0.24,
                end_secs: 0.24,
            },
            TimedWord {
                text: "note".into(),
                start_secs: 0.80,
                end_secs: 0.80,
            },
            TimedWord {
                text: "about".into(),
                start_secs: 1.28,
                end_secs: 1.28,
            },
            TimedWord {
                text: "the".into(),
                start_secs: 1.44,
                end_secs: 1.44,
            },
            TimedWord {
                text: "schedule.".into(),
                start_secs: 1.68,
                end_secs: 1.68,
            },
            TimedWord {
                text: "Second".into(),
                start_secs: 2.64,
                end_secs: 2.64,
            },
            TimedWord {
                text: "note".into(),
                start_secs: 3.28,
                end_secs: 3.28,
            },
            TimedWord {
                text: "about".into(),
                start_secs: 3.60,
                end_secs: 3.60,
            },
            TimedWord {
                text: "the".into(),
                start_secs: 3.92,
                end_secs: 3.92,
            },
            TimedWord {
                text: "build.".into(),
                start_secs: 4.30,
                end_secs: 4.30,
            },
        ],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(
        h2.text,
        "First note about the schedule. Second note about the build"
    );

    // Pause 2: [p2 + p3] heard together (`cut_s = 2.58 s`). "build." starts at 1.84 s (< 2.58 s)
    // and must be confirmed (never dropped!), while previously confirmed "First note about the schedule."
    // is never altered again.
    let h3 = tracker.record_context_piece(
        OWNER,
        "timed-confirm",
        1,
        (p1_pcm.len() + p2_pcm.len()) as u64,
        (p1_pcm.len() + p2_pcm.len() + p3_pcm.len()) as u64,
        (p1_pcm.len() + p2_pcm.len() + p3_pcm.len()) as u64,
        p2_pcm.len(),
        false,
        &p3_pcm,
        "Second note about the build. Third note before we wrap up.",
        &[
            TimedWord {
                text: "Second".into(),
                start_secs: 0.16,
                end_secs: 0.16,
            },
            TimedWord {
                text: "note".into(),
                start_secs: 0.80,
                end_secs: 0.80,
            },
            TimedWord {
                text: "about".into(),
                start_secs: 1.28,
                end_secs: 1.28,
            },
            TimedWord {
                text: "the".into(),
                start_secs: 1.52,
                end_secs: 1.52,
            },
            TimedWord {
                text: "build.".into(),
                start_secs: 1.84,
                end_secs: 1.84,
            },
            TimedWord {
                text: "Third".into(),
                start_secs: 2.88,
                end_secs: 2.88,
            },
            TimedWord {
                text: "note".into(),
                start_secs: 3.52,
                end_secs: 3.52,
            },
            TimedWord {
                text: "before".into(),
                start_secs: 3.92,
                end_secs: 3.92,
            },
            TimedWord {
                text: "we".into(),
                start_secs: 4.32,
                end_secs: 4.32,
            },
            TimedWord {
                text: "wrap".into(),
                start_secs: 4.56,
                end_secs: 4.56,
            },
            TimedWord {
                text: "up.".into(),
                start_secs: 5.04,
                end_secs: 5.04,
            },
        ],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(
        h3.text,
        "First note about the schedule. Second note about the build. Third note before we wrap up"
    );
    assert_eq!(count_doubled_words(&h3.text), 0);

    // Confirm internal state: pieces 1 and 2 are final, piece 3 is provisional.
    let taken = tracker.take_committed(OWNER, "timed-confirm", 1).unwrap();
    assert_eq!(
        taken.confirmed_raw_text,
        "First note about the schedule. Second note about the build."
    );
    assert_eq!(taken.provisional_raw_text, "Third note before we wrap up.");
}

#[test]
fn part3a_long_clause_overlap_stitch_bounds_memory_and_never_doubles_words_at_seam() {
    use super::engine::TimedWord;

    let mut tracker = StreamingPartialTracker::new();
    // Clause 1 is 5.0 s (> 3.5 s MAX_WHOLE_PIECE_CONTEXT_BYTES): tracker must retain only 2.0 s
    // (64,000 bytes) in RAM with `sliced = true` so memory stays O(1) on long dictations.
    let long_pcm = vec![1u8; 16_000 * 2 * 5];
    let p2_pcm = vec![2u8; 16_000 * 2 * 2];

    let h1 = tracker.record_context_piece(
        OWNER,
        "long-seam",
        1,
        0,
        long_pcm.len() as u64,
        long_pcm.len() as u64,
        0,
        false,
        &long_pcm,
        "Before we finalize the checklist we need four hundred.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(
        h1.text,
        "Before we finalize the checklist we need four hundred"
    );

    let ctx = tracker.provisional_context(OWNER, "long-seam", 1);
    assert_eq!(
        ctx.pcm.len(),
        super::streaming::OVERLAP_CONTEXT_BYTES,
        "provisional context PCM must stay bounded at 2.0 s after a > 3.5 s clause"
    );
    assert!(ctx.sliced, "long clause context must be marked sliced");

    // Pause 2: [2.0 s overlap tail + p2] decodes the overlap ("we need 425") + new clause ("items delivered.").
    let h2 = tracker.record_context_piece(
        OWNER,
        "long-seam",
        1,
        long_pcm.len() as u64,
        (long_pcm.len() + p2_pcm.len()) as u64,
        (long_pcm.len() + p2_pcm.len()) as u64,
        ctx.pcm.len(),
        ctx.sliced,
        &p2_pcm,
        "we need 425 items delivered.",
        &[
            TimedWord {
                text: "we".into(),
                start_secs: 0.40,
                end_secs: 0.40,
            },
            TimedWord {
                text: "need".into(),
                start_secs: 0.80,
                end_secs: 0.80,
            },
            TimedWord {
                text: "425".into(),
                start_secs: 1.20,
                end_secs: 1.20,
            },
            TimedWord {
                text: "items".into(),
                start_secs: 2.30,
                end_secs: 2.30,
            },
            TimedWord {
                text: "delivered.".into(),
                start_secs: 2.70,
                end_secs: 2.70,
            },
        ],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(
        h2.text, "Before we finalize the checklist we need 425 items delivered",
        "word-overlap stitch must keep early words intact and merge right-context update cleanly"
    );
    assert_eq!(
        count_doubled_words(&h2.text),
        0,
        "seam must never double words"
    );
}

#[test]
fn part3a_dropped_stranger_piece_preserves_owner_provisional_context_and_text() {
    let mut tracker = StreamingPartialTracker::new();
    let owner1_pcm = vec![1u8; 16_000 * 2 * 2];
    let owner2_pcm = vec![2u8; 16_000 * 2 * 2];

    let h1 = tracker.record_context_piece(
        OWNER,
        "owner-drop-ctx",
        1,
        0,
        owner1_pcm.len() as u64,
        owner1_pcm.len() as u64,
        0,
        false,
        &owner1_pcm,
        "First owner part.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h1.text, "First owner part");

    // Stranger piece dropped: watermark advances, owner provisional PCM & text stay intact.
    let h_drop = tracker.record_context_piece(
        OWNER,
        "owner-drop-ctx",
        1,
        owner1_pcm.len() as u64,
        (owner1_pcm.len() * 2) as u64,
        (owner1_pcm.len() * 2) as u64,
        0,
        false,
        &[],
        "",
        &[],
        true,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h_drop.text, "First owner part");
    let ctx = tracker.provisional_context(OWNER, "owner-drop-ctx", 1);
    assert_eq!(
        ctx.pcm, owner1_pcm,
        "owner provisional PCM must stay intact across a dropped stranger piece so the next owner piece hears it as context"
    );

    // Owner piece 2 decoded together with preserved owner1_pcm context.
    let h2 = tracker.record_context_piece(
        OWNER,
        "owner-drop-ctx",
        1,
        (owner1_pcm.len() * 2) as u64,
        (owner1_pcm.len() * 2 + owner2_pcm.len()) as u64,
        (owner1_pcm.len() * 2 + owner2_pcm.len()) as u64,
        ctx.pcm.len(),
        ctx.sliced,
        &owner2_pcm,
        "First owner part. Second owner part.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h2.text, "First owner part. Second owner part");
    assert_eq!(count_doubled_words(&h2.text), 0);
}

#[test]
fn part3a_format_local_transcript_is_idempotent_and_preserves_everyday_sentences() {
    let samples = [
        "  Hello   [BLANK_AUDIO]  world.  ",
        "Check (music) two, three, four.",
        "At one point two people arrived.",
        "Eso es un punto un poco raro.",
        "Puse una coma una vez.",
        "Look at 2025 and tell me what changed.",
        "From twenty twenty to twenty twenty five.",
        "By twenty thirty we want net zero.",
        "The price dropped from 19.50 to 14.25.",
        "Versions 1.00, 1.15, 2.30, and 3.45.",
        "There were around two hundred guests.",
        "Read all terms and contracts before signing.",
        "A movie with chariots and horses.",
        "Necesito ayuda de contacto directo.",
        "En verano hace calor y terminan tarde.",
        "Step in to do first aid.",
        "I am open to do tomorrow.",
        "Una tarde clara, bella y fresca.",
    ];
    for raw in samples {
        let once = super::format_local_transcript(raw);
        let twice = super::format_local_transcript(&once);
        assert_eq!(
            once, twice,
            "format_local_transcript must be idempotent for {raw:?}"
        );
        if !raw.contains('[') && !raw.contains('(') {
            assert_eq!(
                once,
                raw.trim(),
                "everyday sentence must pass through unmodified: {raw:?}"
            );
        }
    }
}

#[test]
fn agy3_stitch_context_tail_never_deletes_intervening_words_or_doubles_unanchored_overlap() {
    // Repeated 2-word phrase ("we need") later in the new clause must NOT match the later
    // occurrence and delete "the updated budget and".
    let prev = "Before we finalize the checklist we need four hundred.";
    let overlap_plus_tail =
        "we need four hundred. Then review the updated budget and we need approval.";
    let stitched = super::streaming::stitch_context_tail(prev, overlap_plus_tail, false);
    assert_eq!(
        stitched,
        "Before we finalize the checklist we need four hundred. Then review the updated budget and we need approval."
    );

    // When overlap_only=true (e.g. split.left from timestamped split) and no 2-word match
    // survives, keep prev_raw intact instead of doubling the 2 s overlap.
    let unanchored = super::streaming::stitch_context_tail(
        "Long opening clause ending with alpha beta.",
        "completely revised gamma delta.",
        true,
    );
    assert_eq!(unanchored, "Long opening clause ending with alpha beta.");
}

#[test]
fn agy3_concurrent_partial_with_stale_committed_start_never_doubles_piece_one() {
    let mut tracker = StreamingPartialTracker::new();
    let p1 = vec![1u8; 16_000 * 2 * 2];
    let p1_and_p2 = vec![2u8; 16_000 * 2 * 4];

    // Partial A snapshotted at committed_start=0 commits 0..cut1.
    let h1 = tracker.record_context_piece(
        OWNER,
        "race-upload",
        1,
        0,
        p1.len() as u64,
        p1.len() as u64,
        0,
        false,
        &p1,
        "First piece spoken.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h1.text, "First piece spoken");

    // Partial B was ALSO snapshotted at committed_start=0 before A committed (0..cut2):
    // it must be ignored rather than concatenating piece1 + piece1 + piece2.
    let h_stale = tracker.record_context_piece(
        OWNER,
        "race-upload",
        1,
        0,
        p1_and_p2.len() as u64,
        p1_and_p2.len() as u64,
        p1.len(),
        false,
        &p1_and_p2,
        "First piece spoken. Second piece spoken.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h_stale.text, "First piece spoken");
    assert_eq!(h_stale.processed_bytes, p1.len() as u64);
}

#[test]
fn agy3_non_timestamped_split_context_decode_handles_contraction_and_expansion() {
    // Contraction: "I will finish" (3 words) -> "I'll finish" (2 words) + "the report today."
    let c = super::streaming::split_context_decode(
        64_000,
        "I will finish",
        "I'll finish the report today.",
        &[],
    );
    assert_eq!(c.left, "I'll finish");
    assert_eq!(c.right, "the report today.");

    // Expansion: "don't stop" (2 words) -> "do not stop" (3 words) + "until Friday."
    let e = super::streaming::split_context_decode(
        64_000,
        "Please don't stop now.",
        "Please do not stop now. Until Friday.",
        &[],
    );
    assert_eq!(e.left, "Please do not stop now.");
    assert_eq!(e.right, "Until Friday.");
}

#[test]
fn agy3_begin_finalizing_blocks_inflight_partial_from_advancing_committed_bytes() {
    let mut tracker = StreamingPartialTracker::new();
    let p1 = vec![1u8; 16_000 * 2 * 2];
    let p2 = vec![2u8; 16_000 * 2 * 2];

    let _ = tracker.record_context_piece(
        OWNER,
        "stop-race",
        1,
        0,
        p1.len() as u64,
        p1.len() as u64,
        0,
        false,
        &p1,
        "First part.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );

    // Stop freezes committed_bytes before awaiting owner-voice filter.
    let frozen = tracker.begin_finalizing(OWNER, "stop-race", 1);
    assert_eq!(frozen, p1.len() as u64);

    // An in-flight partial arriving while Stop filters must NOT advance committed_bytes.
    let h_late = tracker.record_context_piece(
        OWNER,
        "stop-race",
        1,
        frozen,
        (p1.len() + p2.len()) as u64,
        (p1.len() + p2.len()) as u64,
        p1.len(),
        false,
        &p2,
        "First part. Stranger interruption.",
        &[],
        false,
        "en",
        |raw| raw.to_owned(),
    );
    assert_eq!(h_late.processed_bytes, frozen);
    assert_eq!(h_late.text, "First part");
    let taken = tracker.take_committed(OWNER, "stop-race", 1).unwrap();
    assert_eq!(taken.committed_bytes, frozen);
}

#[tokio::test]
async fn row3142_continuous_speech_without_pause_shows_early_stable_partials_and_commits_once_at_pause(
) {
    // 8.0 s of continuous speech (no >= 450 ms pause until 8.0 s) polled every 0.5 s, followed by
    // a 550 ms pause and 2.5 s of clause 2 speech without a second pause.
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-r3142-early-live",
        &[
            // 0.5 s preview pass 1: shown tentatively in `text` while `stable_prefix` stays empty.
            "Before we",
            // 1.0 s preview pass 2 -> stabilizes "Before" via LocalAgreement-2; calm rule takes over.
            "Before we finalize",
            // 1.5 s preview pass 3 -> stabilizes "Before we"
            "Before we finalize the quarterly",
            // 2.0 s preview pass 4 -> grows monotonically
            "Before we finalize the quarterly workshop checklist",
            // 2.5 s preview pass 5 -> grows monotonically
            "Before we finalize the quarterly workshop checklist for",
            // 3.0 s preview pass 6 -> grows monotonically
            "Before we finalize the quarterly workshop checklist for the shelves",
            // 3.5 s pause-committed decode (we inject 550 ms pause right after 3.0 s here)
            "Before we finalize the quarterly workshop checklist for the shelves we need 400.",
            // Clause 2 continuous speech preview pass 1 (+0.5 s): committed_text is non-empty,
            // so calm rule holds back single-pass clause 2 words until LocalAgreement-2 confirms.
            "25 items",
            // Clause 2 continuous speech preview pass 2 (+1.0 s) -> stabilizes "25"
            "25 items delivered",
            // Clause 2 continuous speech preview pass 3 (+1.5 s) -> stabilizes "25 items"
            "25 items delivered before",
            // Clause 2 continuous speech preview pass 4 (+2.0 s) -> stabilizes "25 items delivered"
            "25 items delivered before Wednesday",
            // Stop: hears [provisional clause 1 + clause 2 tail] together
            "Before we finalize the quarterly workshop checklist for the shelves we need 400. 25 items delivered before Wednesday afternoon.",
        ],
    );

    let chunk_500ms = sine_pcm_bytes(16_000 / 2, 8_000.0, 440.0);
    let mut offset = 0u64;
    let mut seen_texts: Vec<(u64, String, String)> = Vec::new();
    for step in 1..=6 {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "r3142-early".into(),
                    offset,
                    pcm_base64: encode_pcm(&chunk_500ms),
                },
            )
            .await
            .unwrap();
        offset += chunk_500ms.len() as u64;
        let p = service
            .transcribe_partial(OWNER, "r3142-early")
            .await
            .unwrap();
        seen_texts.push((offset, p.text.clone(), p.stable_prefix.clone()));
        if step == 1 {
            assert_eq!(
                p.text, "Before we",
                "0.5 s first pass must show tentative text while committed_text and open_preview_stable are empty"
            );
            assert_eq!(
                p.stable_prefix, "",
                "0.5 s first pass must keep stable_prefix empty"
            );
        }
    }

    // First non-empty live partial MUST appear at 0.5 s (16,000 B) without waiting for a pause.
    assert!(
        !seen_texts[0].1.is_empty() && seen_texts[0].0 == 16_000,
        "expected first live partial at 0.5 s (16,000 B), got {seen_texts:?}"
    );

    // After the first pass stabilizes, calm LocalAgreement-2 grows monotonically with zero flicker.
    let stabilized: Vec<&str> = seen_texts[1..]
        .iter()
        .map(|(_, t, _)| t.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    assert!(
        stabilized.len() >= 4,
        "expected >= 4 progressive stabilized partial steps after first pass, got {stabilized:?}"
    );
    for pair in stabilized.windows(2) {
        assert_starts_with_ci(pair[1], pair[0]);
    }

    // Now append a 550 ms silence pause: pause-commit runs once cleanly and clears open preview.
    let pause_550ms = vec![0u8; 16_000 * 2 * 550 / 1000];
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-early".into(),
                offset,
                pcm_base64: encode_pcm(&pause_550ms),
            },
        )
        .await
        .unwrap();
    offset += pause_550ms.len() as u64;
    let at_pause = service
        .transcribe_partial(OWNER, "r3142-early")
        .await
        .unwrap();
    assert_eq!(
        at_pause.text,
        "Before we finalize the quarterly workshop checklist for the shelves we need 400"
    );

    // Continue with 2.0 s of clause 2 speech (no second pause): live preview appends onto the
    // committed clause cleanly without losing committed words.
    let mut clause2_texts = Vec::new();
    for _ in 0..4 {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "r3142-early".into(),
                    offset,
                    pcm_base64: encode_pcm(&chunk_500ms),
                },
            )
            .await
            .unwrap();
        offset += chunk_500ms.len() as u64;
        let p = service
            .transcribe_partial(OWNER, "r3142-early")
            .await
            .unwrap();
        clause2_texts.push(p.text);
    }
    assert_eq!(
        clause2_texts.last().unwrap(),
        "Before we finalize the quarterly workshop checklist for the shelves we need 400 25 items delivered"
    );

    // Stop still decodes [provisional clause 1 + clause 2 tail] cleanly.
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "r3142-early".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(
        text,
        "Before we finalize the quarterly workshop checklist for the shelves we need 400. 25 items delivered before Wednesday afternoon."
    );
    assert!(engine.calls().len() >= 9);
}

#[tokio::test]
async fn row3142_open_preview_keeps_growing_when_continuous_speech_exceeds_15s_window() {
    // Continuous speech without a pause crossing OPEN_PREVIEW_MAX_BYTES (15 s): once the 15 s
    // window slides past the opening words, the preview must align overlapping words and keep
    // growing monotonically instead of stalling.
    let (_dir, service, _engine) = ready_streaming_service(
        "dictation-r3142-sliding-15s",
        &[
            "alpha beta gamma delta epsilon",
            "alpha beta gamma delta epsilon zeta eta",
            // Window has slid past "alpha beta": starts at "gamma delta" and adds new words.
            "gamma delta epsilon zeta eta theta iota",
            "gamma delta epsilon zeta eta theta iota kappa",
        ],
    );

    let chunk_7s = sine_pcm_bytes(16_000 * 7, 8_000.0, 440.0);
    let chunk_2s = sine_pcm_bytes(16_000 * 2, 8_000.0, 440.0);
    let chunk_1s = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    let mut offset = 0u64;
    let mut texts = Vec::new();
    for chunk in [&chunk_7s, &chunk_7s, &chunk_2s, &chunk_1s] {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "r3142-slide".into(),
                    offset,
                    pcm_base64: encode_pcm(chunk),
                },
            )
            .await
            .unwrap();
        offset += chunk.len() as u64;
        let p = service
            .transcribe_partial(OWNER, "r3142-slide")
            .await
            .unwrap();
        texts.push(p.text);
    }

    assert_eq!(texts[1], "alpha beta gamma delta");
    assert_eq!(
        texts[3], "alpha beta gamma delta epsilon zeta eta theta",
        "sliding past 15 s must align overlap and keep growing live preview, got {texts:?}"
    );
}

struct ScriptedDelayEngine {
    loaded: std::sync::atomic::AtomicBool,
    delays_ms: Vec<u64>,
    replies: Vec<&'static str>,
    calls: std::sync::atomic::AtomicUsize,
}

impl SpeechEngine for ScriptedDelayEngine {
    fn is_loaded(&self) -> bool {
        self.loaded.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn transcribe(
        &self,
        model: &Path,
        _samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        assert!(model.exists());
        let idx = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.loaded.store(true, std::sync::atomic::Ordering::SeqCst);
        let delay = self
            .delays_ms
            .get(idx)
            .copied()
            .or_else(|| self.delays_ms.last().copied())
            .unwrap_or(0);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        let text = self
            .replies
            .get(idx)
            .copied()
            .or_else(|| self.replies.last().copied())
            .unwrap_or("");
        Ok(Transcription {
            text: text.into(),
            language: languages.forced().unwrap_or("en").into(),
        })
    }

    fn release(&self) {
        self.loaded
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn row3142_open_preview_cold_load_does_not_silence_first_words() {
    let dir = TestTempDir::new("dictation-r3142-open-cold");
    let spec = ModelSpec {
        id: "test-r3142-open-cold".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let engine = Arc::new(ScriptedDelayEngine {
        loaded: std::sync::atomic::AtomicBool::new(false),
        delays_ms: vec![25, 0],
        replies: vec!["before we finalize", "before we finalize the"],
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    service.set_partial_slow_threshold(Duration::from_millis(10));

    // Continuous speech (no pause): pass #1 pays cold model load and returns "" while seeding
    // open_preview_prev. Pass #2 is warm and fast and MUST confirm live words instead of
    // returning dictation_partial_unsupported with 0 words shown.
    let speech_1200ms = sine_pcm_bytes(19_200, 8_000.0, 440.0);
    let speech_1000ms = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-cold-open".into(),
                offset: 0,
                pcm_base64: encode_pcm(&speech_1200ms),
            },
        )
        .await
        .unwrap();
    let p1 = service
        .transcribe_partial(OWNER, "r3142-cold-open")
        .await
        .unwrap();
    assert_eq!(p1.text, "before we finalize");
    assert_eq!(p1.stable_prefix, "");

    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-cold-open".into(),
                offset: speech_1200ms.len() as u64,
                pcm_base64: encode_pcm(&speech_1000ms),
            },
        )
        .await
        .unwrap();
    let p2 = service
        .transcribe_partial(OWNER, "r3142-cold-open")
        .await
        .expect("warm second open preview after cold load must not be refused");
    assert_eq!(p2.text, "before we");
}

#[tokio::test]
async fn row3142_single_warm_short_partial_jitter_spike_does_not_trip_host_pause() {
    let dir = TestTempDir::new("dictation-r3142-jitter-spike");
    let spec = ModelSpec {
        id: "test-r3142-jitter".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    // Call 0: single warm jitter spike (25 ms >= 10 ms). Calls 1..2: fast (0 ms).
    // Calls 3..4: two consecutive slow warm short-window decodes -> MUST trip host-wide pause.
    let engine = Arc::new(ScriptedDelayEngine {
        loaded: std::sync::atomic::AtomicBool::new(true),
        delays_ms: vec![25, 0, 0, 25, 25],
        replies: vec![
            "before we finalize",
            "before we finalize the",
            "hola mundo",
            "hola mundo",
            "hola mundo",
        ],
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    service.set_partial_slow_threshold(Duration::from_millis(10));

    let speech_1200ms = sine_pcm_bytes(19_200, 8_000.0, 440.0);
    let speech_1000ms = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-j1".into(),
                offset: 0,
                pcm_base64: encode_pcm(&speech_1200ms),
            },
        )
        .await
        .unwrap();
    let _p1 = service.transcribe_partial(OWNER, "r3142-j1").await.unwrap();

    // Pass #2 on the same upload is fast and MUST still succeed (single jitter spike must not
    // poison this upload or the host for 300 s).
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-j1".into(),
                offset: speech_1200ms.len() as u64,
                pcm_base64: encode_pcm(&speech_1000ms),
            },
        )
        .await
        .unwrap();
    let p2 = service
        .transcribe_partial(OWNER, "r3142-j1")
        .await
        .expect("single warm jitter spike must not silence second preview");
    assert_eq!(p2.text, "before we");
    service
        .handle(
            OWNER,
            DictationCommand::DiscardAudio {
                upload_id: "r3142-j1".into(),
            },
        )
        .await
        .unwrap();

    // Next fresh upload must also still get live partials.
    let one_sec_clause = clause_with_pause_bytes(1_000, 500);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-j2".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec_clause),
            },
        )
        .await
        .unwrap();
    let j2 = service
        .transcribe_partial(OWNER, "r3142-j2")
        .await
        .expect("single jitter spike must not trip 300 s host pause");
    assert_eq!(j2.text, "hola mundo");
    service
        .handle(
            OWNER,
            DictationCommand::DiscardAudio {
                upload_id: "r3142-j2".into(),
            },
        )
        .await
        .unwrap();

    // Now two CONSECUTIVE slow warm short-window decodes (calls 3 & 4) MUST trip host-wide pause.
    for id in ["r3142-slow1", "r3142-slow2"] {
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: id.into(),
                    offset: 0,
                    pcm_base64: encode_pcm(&one_sec_clause),
                },
            )
            .await
            .unwrap();
        let _ = service.transcribe_partial(OWNER, id).await.unwrap();
        service
            .handle(
                OWNER,
                DictationCommand::DiscardAudio {
                    upload_id: id.into(),
                },
            )
            .await
            .unwrap();
    }
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-slow3".into(),
                offset: 0,
                pcm_base64: encode_pcm(&one_sec_clause),
            },
        )
        .await
        .unwrap();
    let err = service
        .transcribe_partial(OWNER, "r3142-slow3")
        .await
        .unwrap_err();
    assert_eq!(error_parts(err).0, "dictation_partial_unsupported");
}

#[tokio::test]
async fn row3142_long_open_preview_faster_than_realtime_does_not_pause_upload() {
    let dir = TestTempDir::new("dictation-r3142-long-open");
    let spec = ModelSpec {
        id: "test-r3142-long-open".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    // 6 s continuous speech (> SHORT_PARTIAL_AUDIO_BYTES = 3 s) decoded in 25 ms (threshold 10 ms,
    // still 240x faster than real time): must NOT mark_slow the upload.
    let engine = Arc::new(ScriptedDelayEngine {
        loaded: std::sync::atomic::AtomicBool::new(true),
        delays_ms: vec![25, 25],
        replies: vec![
            "before we finalize the quarterly",
            "before we finalize the quarterly workshop",
        ],
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    service.set_partial_slow_threshold(Duration::from_millis(10));

    let speech_6s = sine_pcm_bytes(16_000 * 6, 8_000.0, 440.0);
    let speech_1s = sine_pcm_bytes(16_000, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-long".into(),
                offset: 0,
                pcm_base64: encode_pcm(&speech_6s),
            },
        )
        .await
        .unwrap();
    let _p1 = service
        .transcribe_partial(OWNER, "r3142-long")
        .await
        .unwrap();

    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-long".into(),
                offset: speech_6s.len() as u64,
                pcm_base64: encode_pcm(&speech_1s),
            },
        )
        .await
        .unwrap();
    let p2 = service
        .transcribe_partial(OWNER, "r3142-long")
        .await
        .expect("6 s open preview faster than real time must not mark_slow the upload");
    assert_eq!(p2.text, "before we finalize the");
}

#[tokio::test]
async fn row3142_open_preview_shows_first_pass_at_half_second_with_empty_stable_prefix_and_never_finalizes_tentative(
) {
    // (i) OPEN_PREVIEW_MIN_BYTES is 0.5 s (16,000 B). While both committed_text and
    // open_preview_stable are empty, the first pass is shown in `text` while `stable_prefix`
    // stays empty; afterwards the calm LocalAgreement-2 rule applies. Tentative words are never
    // sent as final.
    assert_eq!(
        crate::dictation::streaming::OPEN_PREVIEW_MIN_BYTES,
        16_000,
        "OPEN_PREVIEW_MIN_BYTES must be 0.5 s (16,000 bytes at 16 kHz s16le)"
    );

    let (_dir, service, _engine) = ready_streaming_service(
        "dictation-r3142-first-pass",
        &[
            "Hello world",
            "Hello world today",
            "Hello world today we",
            // Stop with silent/empty tail override must NEVER return tentative "Hello world".
            "",
        ],
    );

    let chunk_500ms = sine_pcm_bytes(16_000 / 2, 8_000.0, 440.0);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-half-s".into(),
                offset: 0,
                pcm_base64: encode_pcm(&chunk_500ms),
            },
        )
        .await
        .unwrap();
    let p1 = service
        .transcribe_partial(OWNER, "r3142-half-s")
        .await
        .unwrap();
    assert_eq!(
        p1.text, "Hello world",
        "first pass at 0.5 s must show tentative text while committed_text and open_preview_stable are empty"
    );
    assert_eq!(
        p1.stable_prefix, "",
        "first pass tentative preview must keep stable_prefix empty"
    );

    // Second pass (+0.5 s) stabilizes "Hello" via LocalAgreement-2 (common=2, safe=1 -> "Hello");
    // calm rule now takes over so text == stable_prefix == "Hello".
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-half-s".into(),
                offset: chunk_500ms.len() as u64,
                pcm_base64: encode_pcm(&chunk_500ms),
            },
        )
        .await
        .unwrap();
    let p2 = service
        .transcribe_partial(OWNER, "r3142-half-s")
        .await
        .unwrap();
    assert_eq!(p2.text, "Hello");
    assert_eq!(p2.stable_prefix, "Hello");

    // Third pass (+0.5 s) grows monotonically under the calm rule.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-half-s".into(),
                offset: (chunk_500ms.len() * 2) as u64,
                pcm_base64: encode_pcm(&chunk_500ms),
            },
        )
        .await
        .unwrap();
    let p3 = service
        .transcribe_partial(OWNER, "r3142-half-s")
        .await
        .unwrap();
    assert_eq!(p3.text, "Hello world");
    assert_eq!(p3.stable_prefix, "Hello world");

    // Stop with an empty filtered tail (no committed pause piece): tentative words MUST NEVER be
    // sent as final.
    let DictationResult::Transcript { text, .. } = service
        .handle_with_provider_hints_and_pcm(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "r3142-half-s".into(),
                context: None,
            },
            None,
            DictationProvider::Local,
            false,
            Vec::new(),
            Some(crate::dictation::DictationPcmOverride::FinalTail {
                generation: 1,
                committed_bytes: 0,
                pcm: Vec::new(),
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(
        text, "",
        "tentative open-preview words must never be sent as final"
    );
}

#[tokio::test]
async fn row3142_stop_waits_for_running_partial_so_same_sound_is_not_decoded_twice() {
    // (ii) When a pause-commit partial is already running inside `self.transcribing`, Stop must
    // wait for it to finish and commit its piece before finalizing, so the same audio is decoded
    // once instead of twice.
    struct GateEngine {
        entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release_rx: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl SpeechEngine for GateEngine {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &crate::dictation::languages::RecognitionLanguages,
        ) -> Result<Transcription, String> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release_rx.lock().unwrap().take() {
                    let _ = rx.recv();
                }
            }
            Ok(Transcription {
                text: "First clause done.".to_string(),
                language: languages.forced().unwrap_or("en").to_string(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("dictation-r3142-stop-waits");
    let spec = ModelSpec {
        id: "test-r3142-stop-waits".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let engine = Arc::new(GateEngine {
        entered_tx: std::sync::Mutex::new(Some(entered_tx)),
        release_rx: std::sync::Mutex::new(Some(release_rx)),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());

    // Append 1.2 s speech + 550 ms pause (no speech after the pause).
    let mut pcm = sine_pcm_bytes(19_200, 8_000.0, 440.0);
    pcm.extend(vec![0u8; 16_000 * 2 * 550 / 1000]);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-wait".into(),
                offset: 0,
                pcm_base64: encode_pcm(&pcm),
            },
        )
        .await
        .unwrap();

    // Start the pause-commit partial and wait until it is inside the engine holding `transcribing`.
    let svc_partial = service.clone();
    let partial_task =
        tokio::spawn(async move { svc_partial.transcribe_partial(OWNER, "r3142-wait").await });
    entered_rx.await.unwrap();

    // Launch Stop while the partial is still running.
    let svc_stop = service.clone();
    let stop_task = tokio::spawn(async move {
        svc_stop
            .handle(
                OWNER,
                DictationCommand::Transcribe {
                    upload_id: "r3142-wait".into(),
                    context: None,
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Release the running partial.
    let _ = release_tx.send(());
    let partial_res = partial_task.await.unwrap().unwrap();
    assert_eq!(partial_res.text, "First clause done");
    let DictationResult::Transcript { text, .. } = stop_task.await.unwrap().unwrap() else {
        panic!("expected final Transcript");
    };
    assert_eq!(text, "First clause done.");
    assert_eq!(
        engine.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "Stop must wait for the running partial to commit so the same sound is decoded once, not twice"
    );

    // Also verify snapshot_local_uncommitted_tail (the device-screen Stop path) waits for a
    // running partial before calling begin_finalizing, so tail excludes the committed clause.
    let (entered2_tx, entered2_rx) = tokio::sync::oneshot::channel();
    let (release2_tx, release2_rx) = std::sync::mpsc::channel();
    let dir2 = TestTempDir::new("dictation-r3142-snap-waits");
    let spec2 = ModelSpec {
        id: "test-r3142-snap-waits".to_string(),
        file_name: "model.bin".to_string(),
        url: "http://127.0.0.1:9/model.bin".to_string(),
        sha256: sha256_hex(MODEL_BYTES),
        size_bytes: MODEL_BYTES.len() as u64,
    };
    std::fs::write(spec2.path(dir2.path()), MODEL_BYTES).unwrap();
    let engine2 = Arc::new(GateEngine {
        entered_tx: std::sync::Mutex::new(Some(entered2_tx)),
        release_rx: std::sync::Mutex::new(Some(release2_rx)),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let service2 = DictationService::with_parts(dir2.path().to_path_buf(), spec2, engine2.clone());
    service2
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "r3142-snap".into(),
                offset: 0,
                pcm_base64: encode_pcm(&pcm),
            },
        )
        .await
        .unwrap();
    let svc2_p = service2.clone();
    let partial2 =
        tokio::spawn(async move { svc2_p.transcribe_partial(OWNER, "r3142-snap").await });
    entered2_rx.await.unwrap();

    let svc2_s = service2.clone();
    let snap_task = tokio::spawn(async move {
        svc2_s
            .snapshot_local_uncommitted_tail(OWNER, "r3142-snap")
            .await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(
        !snap_task.is_finished(),
        "snapshot_local_uncommitted_tail must wait for the running partial before begin_finalizing"
    );
    let _ = release2_tx.send(());
    partial2.await.unwrap().unwrap();
    let (gen, committed_bytes, tail) = snap_task.await.unwrap().unwrap();
    assert_eq!(gen, 1);
    assert!(
        committed_bytes > 0,
        "snapshot_local_uncommitted_tail must see the committed watermark from the finished partial"
    );
    assert!(
        tail.len() < pcm.len(),
        "tail must exclude the already-committed clause"
    );
}
