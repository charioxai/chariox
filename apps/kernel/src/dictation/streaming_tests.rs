use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::audio::{AudioError, AudioUploads, MAX_UPLOADS, UPLOAD_TTL};
use super::streaming::{
    partial_window, pcm16_rms_dbfs, stabilize_prefix, BargeInDetector, BargeInEvent,
    PartialHypothesis, StreamingPartialTracker, MIN_PARTIAL_DELTA_BYTES, PARTIAL_WINDOW_BYTES,
    SILENCE_DBFS, VAD_FRAME_BYTES,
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
        language: Option<&str>,
    ) -> Result<Transcription, String> {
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
        .cached_if_fresh(OWNER, "u1", (MIN_PARTIAL_DELTA_BYTES - 2) as u64)
        .expect("below minimum delta returns cached empty hypothesis");
    assert_eq!(initial.text, "");
    assert_eq!(initial.stable_prefix, "");
    assert_eq!(initial.processed_bytes, 0);

    // At MIN_PARTIAL_DELTA_BYTES, cache misses so caller runs Whisper.
    assert!(tracker
        .cached_if_fresh(OWNER, "u1", MIN_PARTIAL_DELTA_BYTES as u64)
        .is_none());
    let h1 = tracker.record(
        OWNER,
        "u1",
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
            (MIN_PARTIAL_DELTA_BYTES + MIN_PARTIAL_DELTA_BYTES / 2) as u64,
        )
        .expect("small delta should reuse cached partial");
    assert_eq!(cached, h1);

    // Once MIN_PARTIAL_DELTA_BYTES of new audio arrives, cache misses and stabilizer advances.
    let second_bytes = (MIN_PARTIAL_DELTA_BYTES * 2) as u64;
    assert!(tracker.cached_if_fresh(OWNER, "u1", second_bytes).is_none());
    let h2 = tracker.record(OWNER, "u1", second_bytes, "Hello world today", "en");
    assert_eq!(h2.stable_prefix, "Hello");
    assert_eq!(h2.processed_bytes, second_bytes);

    // Bounded to MAX_UPLOADS entries (evicts oldest when exceeded).
    let base = Instant::now();
    for idx in 0..(MAX_UPLOADS + 2) {
        tracker.record_at(
            OWNER,
            &format!("cap-{idx}"),
            MIN_PARTIAL_DELTA_BYTES as u64,
            "hello",
            "en",
            base + Duration::from_millis(idx as u64),
        );
    }
    assert_eq!(tracker.len(), MAX_UPLOADS);

    // TTL expiration clears old entries.
    let after_ttl = base + UPLOAD_TTL + Duration::from_secs(5);
    assert!(tracker
        .cached_if_fresh_at(OWNER, "cap-5", MIN_PARTIAL_DELTA_BYTES as u64, after_ttl)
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
            "Hello wor",
            "Hello world how",
            "Hello world [BLANK_AUDIO] how are you",
            "Hello world how are you.",
        ],
    );

    // 0.25 s (8,000 bytes < MIN_PARTIAL_DELTA_BYTES): returns empty cached partial, no Whisper call.
    let quarter_sec = constant_pcm_bytes(4_000, 1_000);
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

    // Reach 0.5 s (16,000 bytes): runs Whisper pass #1.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: 8_000,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    let p1 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p1.text, "Hello wor");
    assert_eq!(p1.stable_prefix, "");
    assert_eq!(p1.language, "en");
    assert_eq!(p1.processed_bytes, 16_000);
    assert_eq!(engine.calls().len(), 1);

    // Add 0.25 s (delta 8,000 < 16,000): returns cached p1 without invoking Whisper again.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: 16_000,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    let p1_cached = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p1_cached, p1);
    assert_eq!(engine.calls().len(), 1);

    // Add another 0.25 s (total 32,000 bytes, delta 16,000): runs Whisper pass #2 and stabilizes "Hello".
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: 24_000,
                pcm_base64: encode_pcm(&quarter_sec),
            },
        )
        .await
        .unwrap();
    let p2 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p2.text, "Hello world how");
    assert_eq!(p2.stable_prefix, "Hello");
    assert_eq!(p2.processed_bytes, 32_000);
    assert_eq!(engine.calls().len(), 2);

    // Add 0.5 s (total 48,000 bytes): runs Whisper pass #3, strips annotations, stabilizes "Hello world how".
    let half_sec = constant_pcm_bytes(8_000, 1_000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "stream-1".into(),
                offset: 32_000,
                pcm_base64: encode_pcm(&half_sec),
            },
        )
        .await
        .unwrap();
    let p3 = service.transcribe_partial(OWNER, "stream-1").await.unwrap();
    assert_eq!(p3.text, "Hello world how are you");
    assert_eq!(p3.stable_prefix, "Hello world how");
    assert_eq!(p3.processed_bytes, 48_000);
    assert_eq!(engine.calls().len(), 3);
    assert_eq!(service.lock().partials.len(), 1);

    // Final Transcribe consumes the upload, clears StreamingPartialTracker, and produces final text.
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
    assert_eq!(text, "Hello world how are you.");
    assert_eq!(language, "en");
    assert_eq!(
        engine.calls(),
        vec![
            (8_000, None),
            (16_000, None),
            (24_000, None),
            (24_000, None)
        ]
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
async fn transcribe_partial_uses_30s_sliding_window_while_final_transcribe_uses_full_audio() {
    let (_dir, service, engine) = ready_streaming_service(
        "dictation-streaming-window",
        &["tail partial", "full final transcript"],
    );

    // Upload 35 seconds of PCM (1,120,000 bytes) in 160 KiB chunks.
    let total_bytes = 35 * 16_000 * 2;
    let chunk_size = 160_000;
    let mut offset = 0;
    while offset < total_bytes {
        let len = (total_bytes - offset).min(chunk_size);
        let chunk = vec![0x01_u8; len];
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "long-1".into(),
                    offset: offset as u64,
                    pcm_base64: encode_pcm(&chunk),
                },
            )
            .await
            .unwrap();
        offset += len;
    }

    let partial = service.transcribe_partial(OWNER, "long-1").await.unwrap();
    assert_eq!(partial.text, "tail partial");
    assert_eq!(partial.processed_bytes, total_bytes as u64);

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
    assert_eq!(text, "full final transcript");

    let calls = engine.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].0,
        PARTIAL_WINDOW_BYTES / 2,
        "partial pass must cap audio to 30 s window"
    );
    assert_eq!(
        calls[1].0,
        total_bytes / 2,
        "final transcribe must still receive the full 35 s recording"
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
        "Streaming partial transcription is available with local Whisper."
    );
    assert!(!retryable);
    assert!(engine.calls().is_empty());

    // Upload was NOT consumed!
    assert_eq!(
        service.lock().uploads.snapshot(OWNER, "remote-1").unwrap(),
        half_sec
    );
}

/// Real whisper.cpp streaming partials on real 16 kHz mono s16le Piper speech.
/// Run with `--ignored --nocapture` on a host that has `/root/.chariox/dev/voice/live-cache/`.
#[tokio::test]
#[ignore = "uses real Whisper ggml-base-q5_1.bin and Piper PCM sample from /root/.chariox/dev/voice/live-cache/"]
async fn live_whisper_streaming_partials_on_piper_speech() {
    let cache_root = PathBuf::from("/root/.chariox/dev/voice/live-cache");
    let pcm_path = cache_root.join("sample_en_16k.pcm");
    let dictation_dir = cache_root.join("dictation");

    let pcm = std::fs::read(&pcm_path).expect("sample_en_16k.pcm must exist in live-cache");
    assert!(
        pcm.len() > 57_600 && pcm.len() % 2 == 0,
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
