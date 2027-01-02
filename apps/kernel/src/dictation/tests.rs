// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::*;
use crate::error::DaemonError;
use crate::local::DictationCommand;
use crate::local::DictationModelState;
use crate::local::DictationProvider;
use crate::local::DictationResult;
use crate::local::DictationStatus;
use crate::local::DICTATION_SAMPLE_RATE_HZ;
use chariox_kernel_base::dictation::audio::AudioError;
use chariox_kernel_base::dictation::audio::AudioUploads;
use chariox_kernel_base::dictation::engine::SpeechEngine;
use chariox_kernel_base::dictation::engine::WhisperEngine;
use std::time::Duration;

pub const OWNER: &str = "user-a";
const FAILING: &str = "fail";
const MODEL_BYTES: &[u8] = b"pretend this is a speech model, long enough to resume in the middle";

pub struct ScriptedEngine {
    heard: Mutex<Vec<(usize, Option<String>)>>,
    choices: Mutex<Vec<crate::dictation::languages::RecognitionLanguages>>,
    text: String,
    fail: bool,
    pub released: AtomicUsize,
}

impl ScriptedEngine {
    pub fn saying(text: &str) -> Self {
        Self {
            heard: Mutex::new(Vec::new()),
            choices: Mutex::new(Vec::new()),
            text: text.to_string(),
            fail: text == FAILING,
            released: AtomicUsize::new(0),
        }
    }
}

impl SpeechEngine for ScriptedEngine {
    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        let language = languages.forced();
        assert!(model.exists(), "the engine only runs on an installed model");
        self.heard
            .lock()
            .unwrap()
            .push((samples.len(), language.map(str::to_string)));
        self.choices.lock().unwrap().push(languages.clone());
        if self.fail {
            return Err("cannot start the speech model".to_string());
        }
        Ok(Transcription {
            text: self.text.clone(),
            language: language.unwrap_or("en").to_string(),
        })
    }
    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chariox-dictation-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn spec_for(url: String, body: &[u8]) -> ModelSpec {
    ModelSpec {
        id: "test-model".to_string(),
        file_name: "model.bin".to_string(),
        url,
        sha256: sha256_hex(body),
        size_bytes: body.len() as u64,
    }
}

/// Serves `body`, honouring `Range` only when `ranges` is set. Returns the URL and the Range headers seen.
pub fn serve(
    body: &'static [u8],
    ranges: bool,
    requests: usize,
) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.bin", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_string();
            let range = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("range: bytes=")
                    .map(|value| value.trim_end_matches('-').to_string())
            });
            log.lock().unwrap().push(range.clone());
            let (status, start) = match (&range, ranges) {
                (Some(start), true) => ("206 Partial Content", start.parse::<usize>().unwrap()),
                _ => ("200 OK", 0),
            };
            let payload = &body[start..];
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(payload);
        }
    });
    (url, seen)
}

fn service(
    dir: &Path,
    spec: ModelSpec,
    text: &str,
) -> (Arc<DictationService>, Arc<ScriptedEngine>) {
    let engine = Arc::new(ScriptedEngine::saying(text));
    (
        DictationService::with_parts(dir.to_path_buf(), spec, engine.clone()),
        engine,
    )
}

pub async fn settle(service: &Arc<DictationService>) -> DictationStatus {
    for _ in 0..200 {
        let status = service.status(OWNER);
        if !matches!(status.model, DictationModelState::Downloading { .. })
            && !matches!(service.lock().download, Download::Running(_))
        {
            return status;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("download did not settle");
}

fn pcm_base64(samples: usize) -> String {
    base64::engine::general_purpose::STANDARD.encode(vec![1_u8; samples * 2])
}

pub fn code(error: DaemonError) -> String {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        other => panic!("unexpected error {other}"),
    }
}

#[tokio::test]
async fn status_is_not_downloaded_until_the_model_is_installed() {
    let dir = scratch("status");
    let (service, _) = service(
        &dir,
        spec_for("http://127.0.0.1:9/model.bin".into(), MODEL_BYTES),
        "hi",
    );
    assert_eq!(
        service.status(OWNER).model,
        DictationModelState::NotDownloaded
    );
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("model.bin"), MODEL_BYTES).unwrap();
    assert_eq!(service.status(OWNER).model, DictationModelState::Ready);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn download_verifies_the_checksum_and_installs_the_model() {
    let dir = scratch("download");
    let (url, seen) = serve(MODEL_BYTES, true, 1);
    let (service, _) = service(&dir, spec_for(url, MODEL_BYTES), "hi");
    let started = service.start_download(OWNER);
    assert!(
        matches!(started.model, DictationModelState::Downloading { total_bytes, .. } if total_bytes == MODEL_BYTES.len() as u64)
    );
    assert_eq!(settle(&service).await.model, DictationModelState::Ready);
    assert_eq!(std::fs::read(dir.join("model.bin")).unwrap(), MODEL_BYTES);
    assert!(!dir.join("model.bin.part").exists());
    assert_eq!(*seen.lock().unwrap(), vec![None]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn download_resumes_a_partial_file_or_restarts_when_range_is_ignored() {
    {
        // Download resumes a partial file with a range request.
        {
            let dir = scratch("resume");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("model.bin.part"), &MODEL_BYTES[..20]).unwrap();
            let (url, seen) = serve(MODEL_BYTES, true, 1);
            let (service, _) = service(&dir, spec_for(url, MODEL_BYTES), "hi");
            service.start_download(OWNER);
            assert_eq!(settle(&service).await.model, DictationModelState::Ready);
            assert_eq!(*seen.lock().unwrap(), vec![Some("20".to_string())]);
            assert_eq!(std::fs::read(dir.join("model.bin")).unwrap(), MODEL_BYTES);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    {
        // Download restarts when the server ignores the range.
        let dir = scratch("norange");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.bin.part"), &MODEL_BYTES[..20]).unwrap();
        let (url, _) = serve(MODEL_BYTES, false, 1);
        let (service, _) = service(&dir, spec_for(url, MODEL_BYTES), "hi");
        service.start_download(OWNER);
        assert_eq!(settle(&service).await.model, DictationModelState::Ready);
        assert_eq!(std::fs::read(dir.join("model.bin")).unwrap(), MODEL_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn a_corrupt_download_is_rejected_and_removed() {
    let dir = scratch("corrupt");
    let (url, _) = serve(MODEL_BYTES, true, 1);
    let mut spec = spec_for(url, MODEL_BYTES);
    spec.sha256 = sha256_hex(b"something else");
    let (service, _) = service(&dir, spec, "hi");
    service.start_download(OWNER);
    let status = settle(&service).await;
    assert!(
        matches!(&status.model, DictationModelState::Failed { reason } if reason.contains("checksum")),
        "{status:?}"
    );
    assert!(!dir.join("model.bin").exists() && !dir.join("model.bin.part").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unreachable_server_fails_with_a_next_step_and_can_be_retried() {
    let dir = scratch("offline");
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.bin", closed.local_addr().unwrap());
    drop(closed);
    let (service, _) = service(&dir, spec_for(url, MODEL_BYTES), "hi");
    service.start_download(OWNER);
    let status = settle(&service).await;
    assert!(
        matches!(&status.model, DictationModelState::Failed { reason } if reason.contains("try again")),
        "{status:?}"
    );
    assert!(matches!(
        service.start_download(OWNER).model,
        DictationModelState::Downloading { .. }
    ));
    settle(&service).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn dictating_without_the_model_says_to_download_it() {
    let dir = scratch("missing");
    let (service, engine) = service(
        &dir,
        spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES),
        "hi",
    );
    let error = service
        .transcribe(OWNER, "rec-1", None)
        .await
        .err()
        .unwrap();
    assert_eq!(code(error), "dictation_model_missing");
    assert!(engine.heard.lock().unwrap().is_empty());
}

fn ready_service(name: &str, text: &str) -> (PathBuf, Arc<DictationService>, Arc<ScriptedEngine>) {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("model.bin"), MODEL_BYTES).unwrap();
    let (service, engine) = service(
        &dir,
        spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES),
        text,
    );
    (dir, service, engine)
}

#[tokio::test]
async fn chunks_are_assembled_in_order_and_transcribed_once() {
    let (dir, service, engine) = ready_service("assemble", " Hello [BLANK_AUDIO] world (music) ");
    let first = service
        .lock()
        .uploads
        .append(OWNER, "rec-1", 0, &pcm_base64(8000))
        .unwrap();
    assert_eq!(first, 16000);
    service
        .lock()
        .uploads
        .append(OWNER, "rec-1", 16000, &pcm_base64(8000))
        .unwrap();
    let DictationResult::Transcript { text, .. } =
        service.transcribe(OWNER, "rec-1", None).await.unwrap()
    else {
        panic!("transcript")
    };
    assert_eq!(text, "Hello world");
    // Row 2446: nobody chose -> automatic detection (never forces English).
    assert_eq!(
        *engine.heard.lock().unwrap(),
        vec![(16000 + 2 * WHISPER_PAD_SAMPLES, None)]
    );
    assert_eq!(
        code(
            service
                .transcribe(OWNER, "rec-1", None)
                .await
                .err()
                .unwrap()
        ),
        "dictation_audio_unknown"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Row 1246: a person chooses their recognition languages; one is used as is, several are detected among
/// themselves, and detecting any language is an explicit choice.
#[tokio::test]
async fn the_chosen_languages_are_saved_used_and_validated() {
    let (dir, service, engine) = ready_service("language", "hola");
    let status = service.status(OWNER);
    let expected_hint: Vec<String> = languages::phone_language_hint().into_iter().collect();
    assert_eq!(
        (
            status.languages,
            status.auto_detect,
            status.languages_chosen
        ),
        (expected_hint, true, false),
        "automatic detection with optional locale hint until the person chooses (row 2446)"
    );
    let DictationResult::Status { status } = service
        .set_languages(OWNER, vec!["es".into()], false)
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(
        (
            status.languages,
            status.auto_detect,
            status.languages_chosen
        ),
        (vec!["es".to_string()], false, true)
    );
    for (languages, auto_detect) in [(vec!["zz-not".to_string()], false), (Vec::new(), false)] {
        assert_eq!(
            code(
                service
                    .set_languages(OWNER, languages, auto_detect)
                    .err()
                    .unwrap()
            ),
            "dictation_language_invalid"
        );
    }
    service
        .lock()
        .uploads
        .append(OWNER, "rec-1", 0, &pcm_base64(16000))
        .unwrap();
    service.transcribe(OWNER, "rec-1", None).await.unwrap();
    assert_eq!(engine.heard.lock().unwrap()[0].1.as_deref(), Some("es"));
    let (reloaded, _) = self::service(
        &dir,
        spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES),
        "x",
    );
    assert_eq!(reloaded.status(OWNER).languages, ["es"]);

    service
        .set_languages(OWNER, vec!["es".into(), "en".into()], false)
        .unwrap();
    assert_eq!(
        service.recognition_languages(OWNER),
        crate::dictation::languages::RecognitionLanguages::Only(vec!["es".into(), "en".into()])
    );
    let DictationResult::Status { status } = service
        .set_languages(OWNER, vec!["es".into(), "en".into()], true)
        .unwrap()
    else {
        panic!("status")
    };
    assert!(status.auto_detect);
    assert_eq!(status.languages, ["es", "en"]);
    assert_eq!(
        service.recognition_languages(OWNER),
        crate::dictation::languages::RecognitionLanguages::Auto
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_recording_too_short_to_hold_speech_is_empty_without_running_the_model() {
    let (dir, service, engine) = ready_service("short", "noise");
    service
        .lock()
        .uploads
        .append(OWNER, "rec-1", 0, &pcm_base64(100))
        .unwrap();
    let DictationResult::Transcript { text, .. } =
        service.transcribe(OWNER, "rec-1", None).await.unwrap()
    else {
        panic!("transcript")
    };
    assert_eq!(text, "");
    assert!(engine.heard.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recordings_are_bounded_and_ordered() {
    let mut uploads = AudioUploads::default();
    assert_eq!(
        uploads.append(OWNER, "bad id", 0, &pcm_base64(10)),
        Err(AudioError::InvalidId)
    );
    assert_eq!(
        uploads.append(OWNER, "a", 0, "not base64!"),
        Err(AudioError::InvalidChunk)
    );
    assert_eq!(
        uploads.append(
            OWNER,
            "a",
            0,
            &base64::engine::general_purpose::STANDARD.encode([1_u8; 3])
        ),
        Err(AudioError::InvalidChunk)
    );
    uploads.append(OWNER, "a", 0, &pcm_base64(10)).unwrap();
    assert_eq!(
        uploads.append(OWNER, "a", 0, &pcm_base64(10)),
        Err(AudioError::OutOfOrder { held: 20 })
    );
    for id in ["b", "c", "d"] {
        uploads.append(OWNER, id, 0, &pcm_base64(10)).unwrap();
    }
    assert_eq!(
        uploads.append(OWNER, "e", 0, &pcm_base64(10)),
        Err(AudioError::Busy)
    );
    let chunk = pcm_base64(100_000);
    let mut offset = 0;
    let counter = AtomicUsize::new(0);
    let outcome = loop {
        counter.fetch_add(1, Ordering::Relaxed);
        match uploads.append(OWNER, "a", 20 + offset, &chunk) {
            Ok(held) => offset = held - 20,
            Err(error) => break error,
        }
    };
    assert_eq!(outcome, AudioError::TooLong);
    let preserved = uploads
        .take(OWNER, "a")
        .expect("hitting the two-minute limit preserves captured audio for transcription");
    assert_eq!(
        preserved.len(),
        crate::local::DICTATION_MAX_AUDIO_BYTES,
        "upload is capped cleanly at DICTATION_MAX_AUDIO_BYTES without discarding speech"
    );
}

#[tokio::test]
async fn row_1422_oversized_dictation_preserves_captured_audio_for_transcription() {
    let dir = crate::test_temp_dir::TestTempDir::new("dictation-row1422-limit");
    std::fs::write(dir.path().join("model.bin"), MODEL_BYTES).unwrap();
    let (svc, engine) = service(
        dir.path(),
        spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES),
        "captured before limit",
    );
    svc.handle_with_vault(
        OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Local,
            origin: None,
        },
        None,
    )
    .await
    .unwrap();

    // Stream chunks up to and past the 120-second cap (DICTATION_MAX_AUDIO_BYTES).
    let chunk_samples = 100_000; // 200,000 bytes (< 256 KiB chunk cap)
    let chunk_bytes = chunk_samples * 2;
    let chunk_b64 = pcm_base64(chunk_samples);
    let mut offset = 0u64;
    let mut saw_too_long = false;
    while offset <= crate::local::DICTATION_MAX_AUDIO_BYTES as u64 {
        match svc
            .handle_with_vault(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: "long-rec".into(),
                    offset,
                    pcm_base64: chunk_b64.clone(),
                },
                None,
            )
            .await
        {
            Ok(DictationResult::AudioAccepted { received_bytes, .. }) => {
                offset = received_bytes;
            }
            Err(error) => {
                assert_eq!(code(error), "dictation_audio_too_long");
                saw_too_long = true;
                break;
            }
            other => panic!("unexpected append result: {other:?}"),
        }
    }
    assert!(
        saw_too_long,
        "append past two minutes must report dictation_audio_too_long"
    );
    assert!(
        offset + chunk_bytes as u64 > crate::local::DICTATION_MAX_AUDIO_BYTES as u64,
        "overflow happened right at the two-minute boundary"
    );

    // Transcribing the upload immediately afterward must succeed with the full two-minute prefix preserved.
    let transcript = svc
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "long-rec".into(),
                context: None,
            },
            None,
        )
        .await
        .expect("captured audio up to the two-minute limit must still transcribe");
    assert_eq!(
        transcript,
        DictationResult::Transcript {
            text: "captured before limit".into(),
            language: "en".into(),
        }
    );
    let heard = engine.heard.lock().unwrap();
    assert_eq!(heard.len(), 1);
    assert!(
        heard[0].0 >= crate::local::DICTATION_MAX_AUDIO_BYTES / 2,
        "engine must receive the full preserved two-minute recording (got {} samples)",
        heard[0].0
    );
}

#[test]
fn whisper_annotations_are_not_dictated() {
    assert_eq!(spoken_text("[BLANK_AUDIO]"), "");
    assert_eq!(
        spoken_text(" (soft music) Hola  mundo [Music] "),
        "Hola mundo"
    );
    assert_eq!(
        spoken_text("an unclosed [bracket stays"),
        "an unclosed [bracket stays"
    );
}

/// Real whisper.cpp on real speech. Run with `--ignored` and set
/// CHARIOX_DICTATION_TEST_MODEL (the pinned model file), CHARIOX_DICTATION_TEST_WAV
/// (16 kHz mono 16-bit WAV with a 44-byte header) and CHARIOX_DICTATION_TEST_WORDS (a phrase it contains).
#[tokio::test]
#[ignore = "needs the downloaded model and a recorded sample; see the doc comment"]
async fn the_real_engine_transcribes_recorded_speech() {
    let var = |name| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let model = PathBuf::from(var("CHARIOX_DICTATION_TEST_MODEL"));
    let wav = std::fs::read(var("CHARIOX_DICTATION_TEST_WAV")).unwrap();
    let dir = scratch("real");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&model, dir.join(ModelSpec::pinned().file_name)).unwrap();
    let service = DictationService::with_parts(
        dir.clone(),
        ModelSpec::pinned(),
        Arc::new(WhisperEngine::default()),
    );
    assert_eq!(service.status(OWNER).model, DictationModelState::Ready);
    for (index, chunk) in wav[44..].chunks(DICTATION_CHUNK).enumerate() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        service
            .lock()
            .uploads
            .append(OWNER, "real-1", (index * DICTATION_CHUNK) as u64, &encoded)
            .unwrap();
    }
    let DictationResult::Transcript { text, language } =
        service.transcribe(OWNER, "real-1", None).await.unwrap()
    else {
        panic!("transcript")
    };
    eprintln!("transcript ({language}): {text}");
    assert!(
        text.to_lowercase()
            .contains(&var("CHARIOX_DICTATION_TEST_WORDS").to_lowercase()),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const DICTATION_CHUNK: usize = 64 * 1024;

#[tokio::test]
async fn a_recording_and_a_language_belong_to_the_user_who_made_them() {
    let (dir, service, engine) = ready_service("owners", "private words");
    service
        .lock()
        .uploads
        .append("alice", "rec-1", 0, &pcm_base64(16000))
        .unwrap();
    assert_eq!(
        code(
            service
                .transcribe("bob", "rec-1", None)
                .await
                .err()
                .unwrap()
        ),
        "dictation_audio_unknown",
        "bob cannot consume alice's recording"
    );
    assert!(engine.heard.lock().unwrap().is_empty());
    let bob_before = service.status("bob");
    service
        .set_languages("alice", vec!["es".into()], false)
        .unwrap();
    let bob_after = service.status("bob");
    assert!(!bob_after.languages_chosen);
    assert_eq!(bob_after.languages, bob_before.languages);
    assert_eq!(
        bob_after.languages,
        languages::phone_language_hint()
            .into_iter()
            .collect::<Vec<_>>()
    );
    assert!(bob_after.auto_detect);
    service.transcribe("alice", "rec-1", None).await.unwrap();
    assert_eq!(engine.heard.lock().unwrap()[0].1.as_deref(), Some("es"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(start_paused = true)]
async fn the_model_is_released_after_five_idle_minutes_even_when_transcription_failed() {
    let (dir, service, engine) = ready_service("failed-idle", FAILING);
    service
        .lock()
        .uploads
        .append(OWNER, "rec-1", 0, &pcm_base64(16000))
        .unwrap();
    let error = service
        .transcribe(OWNER, "rec-1", None)
        .await
        .err()
        .unwrap();
    assert_eq!(code(error), "dictation_transcription_failed");
    tokio::time::sleep(crate::speech_rest::SOON - Duration::from_secs(1)).await;
    assert_eq!(engine.released.load(Ordering::SeqCst), 0, "not yet idle");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(engine.released.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(start_paused = true)]
async fn a_newer_use_keeps_the_model_until_it_has_been_idle_too() {
    let (dir, service, engine) = ready_service("newer-use", "words");
    for (id, wait) in [("rec-1", 200), ("rec-2", 0)] {
        service
            .lock()
            .uploads
            .append(OWNER, id, 0, &pcm_base64(16000))
            .unwrap();
        service.transcribe(OWNER, id, None).await.unwrap();
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    tokio::time::sleep(Duration::from_secs(150)).await;
    assert_eq!(
        engine.released.load(Ordering::SeqCst),
        0,
        "rec-2 is only 150 s old"
    );
    tokio::time::sleep(Duration::from_secs(151)).await;
    assert_eq!(
        engine.released.load(Ordering::SeqCst),
        1,
        "one release for the last use"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn speech_services_can_be_selected_without_sending_a_key() {
    for service in ["local", "openai", "elevenlabs"] {
        let value = serde_json::json!({"op": "set_service", "service": service});
        let command: DictationCommand = serde_json::from_value(value.clone())
            .expect("each speech service has a typed selection command");
        assert_eq!(serde_json::to_value(command).unwrap(), value);
    }
    assert!(serde_json::from_value::<DictationCommand>(
        serde_json::json!({"op": "set_service", "service": "unknown"})
    )
    .is_err());
    assert!(serde_json::from_value::<DictationCommand>(
        serde_json::json!({"op": "set_service", "service": "openai", "key": "must-use-vault"})
    )
    .is_err());
}

#[path = "remote_tests.rs"]
mod remote_tests;

#[tokio::test]
async fn dictation_configuration_is_explicit_persistent_and_can_be_cleared() {
    let dir = scratch("configuration");
    let spec = spec_for("http://127.0.0.1:1/unused".to_string(), MODEL_BYTES);
    let (first, _) = service(&dir, spec.clone(), "words");
    let configured = |service: &Arc<DictationService>| {
        serde_json::to_value(service.status(OWNER)).unwrap()["configured"].clone()
    };
    assert_eq!(configured(&first), serde_json::json!(false));
    first
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Local,
                origin: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(configured(&first), serde_json::json!(true));
    let (restarted, _) = service(&dir, spec.clone(), "words");
    assert_eq!(configured(&restarted), serde_json::json!(true));
    let clear = serde_json::from_value(serde_json::json!({"op":"clear_service"})).unwrap();
    restarted.handle(OWNER, clear).await.unwrap();
    let (cleared, _) = service(&dir, spec, "words");
    assert_eq!(configured(&cleared), serde_json::json!(false));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn dictation_migrates_existing_model_and_remote_selection_without_reasking() {
    for (name, settings, model, expected_service, expected_configured) in [
        ("old-local", r#"{"service":"local"}"#, true, "local", true),
        (
            "old-remote-silent-no-model",
            r#"{"service":"openai"}"#,
            false,
            "local",
            false,
        ),
        (
            "old-remote-silent-with-model",
            r#"{"service":"openai"}"#,
            true,
            "local",
            true,
        ),
        (
            "explicit-remote",
            r#"{"service":"openai","service_explicit":true}"#,
            false,
            "openai",
            true,
        ),
        (
            "old-unused",
            r#"{"service":"local"}"#,
            false,
            "local",
            false,
        ),
    ] {
        let dir = scratch(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), settings).unwrap();
        let spec = spec_for("http://127.0.0.1:1/unused".to_string(), MODEL_BYTES);
        if model {
            std::fs::write(spec.path(&dir), MODEL_BYTES).unwrap();
        }
        let (current, _) = service(&dir, spec, "words");
        let status = serde_json::to_value(current.status(OWNER)).unwrap();
        assert_eq!(
            status["service"],
            serde_json::json!(expected_service),
            "case {name}"
        );
        assert_eq!(
            status["configured"],
            serde_json::json!(expected_configured),
            "case {name}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn phone_stt_recognizes_for_the_call_owner_through_dictations_engine() {
    use crate::calls::{CallTranscriber, LocalCallTranscriber};
    let dir = crate::test_temp_dir::TestTempDir::new("phone-owner");
    let spec = spec_for(String::new(), MODEL_BYTES);
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let (service, engine) = service(dir.path(), spec, "hola");
    for (owner, code) in [("alice", "es"), ("bob", "en")] {
        service
            .handle(
                owner,
                DictationCommand::SetLanguages {
                    languages: vec![code.into()],
                    auto_detect: false,
                },
            )
            .await
            .unwrap();
    }
    let caller = LocalCallTranscriber::for_phone_call(service.clone(), "alice");
    assert_eq!(
        caller.transcribe_16khz_pcm(&[1; 32000]).await.unwrap(),
        "hola"
    );
    assert_eq!(engine.heard.lock().unwrap()[0].1.as_deref(), Some("es"));
    assert_eq!(service.recognition_languages("bob").forced(), Some("en"));
}

#[tokio::test]
async fn row_2446_unselected_uses_auto_across_dictation_and_phone_call_and_whisper_guesses_once_on_whole_recording(
) {
    use crate::calls::{CallTranscriber, LocalCallTranscriber};
    use crate::dictation::languages::RecognitionLanguages;

    // 1. Both phone calls (`agent_call.rs`) and double-press (`press_to_talk.rs`) use
    //    `LocalCallTranscriber::for_phone_call`, which resolves Auto when nobody chose.
    let dir = crate::test_temp_dir::TestTempDir::new("row2446-call-auto");
    let spec = spec_for(String::new(), MODEL_BYTES);
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let (service, engine) = service(dir.path(), spec, "hola");
    let unselected_caller = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    unselected_caller
        .transcribe_16khz_pcm(&[1; 32000])
        .await
        .unwrap();
    assert_eq!(
        engine.choices.lock().unwrap().as_slice(),
        &[RecognitionLanguages::Auto],
        "unselected phone call / double-press must pass Auto, never forced English"
    );
    assert_eq!(engine.heard.lock().unwrap()[0].1, None);
    assert_eq!(
        parakeet_call_languages(service.recognition_languages(OWNER)),
        RecognitionLanguages::Auto,
        "unselected Parakeet phone call / double-press also resolves Auto"
    );

    // Explicit choice still forces the chosen single language.
    service
        .set_languages(OWNER, vec!["es".into()], false)
        .unwrap();
    let chosen_caller = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    chosen_caller
        .transcribe_16khz_pcm(&[1; 32000])
        .await
        .unwrap();
    assert_eq!(engine.heard.lock().unwrap()[1].1.as_deref(), Some("es"));

    // 2. Local Whisper resolves at most one language pass per recording everywhere:
    //    0 extra LID calls for forced single language or Auto (delegated to whisper_full(None)),
    //    and exactly 1 whole-recording candidate LID call for Only(2+).
    let mut detect_calls = 0usize;
    assert_eq!(
        engine::resolve_whisper_language(&RecognitionLanguages::Only(vec!["es".into()]), |_| {
            detect_calls += 1;
            Ok("en".into())
        })
        .unwrap(),
        Some("es".to_string())
    );
    assert_eq!(detect_calls, 0);

    assert_eq!(
        engine::resolve_whisper_language(&RecognitionLanguages::Auto, |_| {
            detect_calls += 1;
            Ok("en".into())
        })
        .unwrap(),
        None
    );
    assert_eq!(detect_calls, 0);

    let mut seen_candidates = Vec::new();
    assert_eq!(
        engine::resolve_whisper_language(
            &RecognitionLanguages::Only(vec!["en".into(), "es".into()]),
            |candidates| {
                detect_calls += 1;
                seen_candidates = candidates.to_vec();
                Ok("es".into())
            },
        )
        .unwrap(),
        Some("es".to_string())
    );
    assert_eq!(detect_calls, 1);
    assert_eq!(seen_candidates, vec!["en".to_string(), "es".to_string()]);
}

#[tokio::test]
async fn phone_stt_checks_the_model_and_the_persons_languages() {
    let dir = crate::test_temp_dir::TestTempDir::new("parakeet");
    let (service, _) = service(dir.path(), ModelSpec::parakeet(), "");
    std::fs::write(dir.path().join("ggml-base-q5_1.bin"), MODEL_BYTES).unwrap();
    assert!(!service.model_ready());
    assert_eq!(service.status(OWNER).model_size_bytes, 671_607_391);
    assert!(service
        .set_languages(OWNER, vec!["en".into(), "es".into()], false)
        .is_ok());
    assert!(service
        .set_languages(OWNER, vec!["ja".into()], false)
        .is_err());
    assert_eq!(service.status(OWNER).languages, ["en", "es"]);
    assert!(service.set_languages(OWNER, vec![], true).is_ok());
}

#[tokio::test]
async fn phone_stt_detects_among_chosen_languages_on_each_whisper_turn() {
    use crate::calls::{CallTranscriber, LocalCallTranscriber};
    use crate::dictation::languages::RecognitionLanguages;
    let dir = crate::test_temp_dir::TestTempDir::new("whisper-per-turn-languages");
    let spec = spec_for(String::new(), MODEL_BYTES);
    std::fs::write(spec.path(dir.path()), MODEL_BYTES).unwrap();
    let (service, engine) = service(dir.path(), spec, "hello");
    service
        .set_languages(OWNER, vec!["es".into(), "en".into()], false)
        .unwrap();
    let first = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    service.set_languages(OWNER, vec![], true).unwrap();
    let second = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    for caller in [&first, &first, &second, &second] {
        caller.transcribe_16khz_pcm(&[1; 32000]).await.unwrap();
    }
    let choices = engine.choices.lock().unwrap().clone();
    let chosen = RecognitionLanguages::Only(vec!["es".into(), "en".into()]);
    assert_eq!(
        choices,
        [
            chosen.clone(),
            chosen,
            RecognitionLanguages::Auto,
            RecognitionLanguages::Auto,
        ]
    );
    let hints: Vec<_> = engine
        .heard
        .lock()
        .unwrap()
        .iter()
        .map(|(_, code)| code.clone())
        .collect();
    assert_eq!(hints, [None, None, None, None]);
}

fn create_sparse_parakeet_model(dir: &Path) {
    let model_dir = ModelSpec::parakeet().path(dir);
    std::fs::create_dir_all(&model_dir).unwrap();
    for (name, bytes) in [
        ("encoder.int8.onnx", 653_312_901_u64),
        ("decoder.int8.onnx", 11_845_274_u64),
        ("joiner.int8.onnx", 6_355_277_u64),
        ("tokens.txt", 93_939_u64),
    ] {
        std::fs::File::create(model_dir.join(name))
            .unwrap()
            .set_len(bytes)
            .unwrap();
    }
}

fn quiet_sine_pcm_bytes(samples: usize, amplitude: f32) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples * 2);
    for idx in 0..samples {
        let phase = 2.0 * std::f32::consts::PI * 400.0 * (idx as f32) / 16_000.0;
        let sample = (phase.sin() * amplitude).round() as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn rms_of(samples: &[f32]) -> f32 {
    let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

struct InspectEngine {
    seen_samples: Mutex<Vec<Vec<f32>>>,
    validate_parakeet: bool,
}

impl SpeechEngine for InspectEngine {
    fn transcribe(
        &self,
        _model: &Path,
        samples: &[f32],
        languages: &crate::dictation::languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        if let (true, crate::dictation::languages::RecognitionLanguages::Only(codes)) =
            (self.validate_parakeet, languages)
        {
            super::parakeet::validate(codes)?;
        }
        self.seen_samples.lock().unwrap().push(samples.to_vec());
        Ok(Transcription {
            text: "hola mundo".into(),
            language: String::new(),
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn local_dictation_normalizes_quiet_audio_and_pads_whisper_only() {
    let quiet = quiet_sine_pcm_bytes(16_000, 180.0);
    let raw_rms = rms_of(&pcm16_to_f32(&quiet));
    let encoded = base64::engine::general_purpose::STANDARD.encode(&quiet);

    // Whisper-mode local dictation applies peak-safe AGC and 250 ms leading/trailing silence padding.
    let whisper_dir = crate::test_temp_dir::TestTempDir::new("dictation-agc-whisper");
    let whisper_spec = spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES);
    std::fs::write(whisper_spec.path(whisper_dir.path()), MODEL_BYTES).unwrap();
    let whisper_engine = Arc::new(InspectEngine {
        seen_samples: Mutex::new(Vec::new()),
        validate_parakeet: false,
    });
    let whisper_service = DictationService::with_parts(
        whisper_dir.path().to_path_buf(),
        whisper_spec,
        whisper_engine.clone(),
    );
    whisper_service
        .lock()
        .uploads
        .append(OWNER, "quiet-w", 0, &encoded)
        .unwrap();
    whisper_service
        .transcribe(OWNER, "quiet-w", None)
        .await
        .unwrap();

    let whisper_seen = whisper_engine.seen_samples.lock().unwrap().clone();
    assert_eq!(whisper_seen.len(), 1);
    let ws = &whisper_seen[0];
    assert_eq!(
        ws.len(),
        16_000 + 2 * 4_000,
        "Whisper local dictation must add 250 ms leading and trailing silence padding"
    );
    assert!(ws[..4_000].iter().all(|&s| s == 0.0));
    assert!(ws[ws.len() - 4_000..].iter().all(|&s| s == 0.0));
    let middle = &ws[4_000..4_000 + 16_000];
    let boosted_rms = rms_of(middle);
    let gain_db = 20.0 * (boosted_rms / raw_rms).log10();
    let peak = middle.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(
        gain_db > 12.0 && gain_db <= 18.5,
        "expected +12..+18 dB AGC lift on quiet mic PCM, got {gain_db:.2} dB"
    );
    assert!(peak <= 0.90, "AGC must stay peak-safe, got peak {peak:.3}");

    // Parakeet-mode local dictation applies the same AGC without extra Whisper silence padding.
    let parakeet_dir = crate::test_temp_dir::TestTempDir::new("dictation-agc-parakeet");
    create_sparse_parakeet_model(parakeet_dir.path());
    let parakeet_engine = Arc::new(InspectEngine {
        seen_samples: Mutex::new(Vec::new()),
        validate_parakeet: false,
    });
    let parakeet_service = DictationService::with_parts(
        parakeet_dir.path().to_path_buf(),
        ModelSpec::parakeet(),
        parakeet_engine.clone(),
    );
    parakeet_service
        .lock()
        .uploads
        .append(OWNER, "quiet-p", 0, &encoded)
        .unwrap();
    parakeet_service
        .transcribe(OWNER, "quiet-p", None)
        .await
        .unwrap();

    let parakeet_seen = parakeet_engine.seen_samples.lock().unwrap().clone();
    assert_eq!(parakeet_seen.len(), 1);
    let ps = &parakeet_seen[0];
    assert_eq!(
        ps.len(),
        16_000,
        "Parakeet local dictation must not add Whisper silence padding"
    );
    let p_gain_db = 20.0 * (rms_of(ps) / raw_rms).log10();
    assert!(
        p_gain_db > 12.0 && p_gain_db <= 18.5,
        "expected +12..+18 dB AGC lift on Parakeet quiet mic PCM, got {p_gain_db:.2} dB"
    );
}

#[tokio::test]
async fn phone_stt_parakeet_call_filters_unsupported_remote_languages() {
    use crate::calls::{CallTranscriber, LocalCallTranscriber};
    let dir = crate::test_temp_dir::TestTempDir::new("parakeet-remote-langs");
    create_sparse_parakeet_model(dir.path());
    let engine = Arc::new(InspectEngine {
        seen_samples: Mutex::new(Vec::new()),
        validate_parakeet: true,
    });
    let service = DictationService::with_parts(
        dir.path().to_path_buf(),
        ModelSpec::parakeet(),
        engine.clone(),
    );

    // Selecting OpenAI permits saving a language list that includes Japanese.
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
    service
        .set_languages(OWNER, vec!["en".into(), "ja".into()], false)
        .unwrap();

    // Opening a local Parakeet call must not fail turn 1 with calls_stt_failed.
    let mixed = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    assert_eq!(
        mixed.transcribe_16khz_pcm(&[1; 32_000]).await.unwrap(),
        "hola mundo"
    );

    // Even when every saved remote language is outside Parakeet's 25 languages, the call still decodes.
    service
        .set_languages(OWNER, vec!["ja".into()], false)
        .unwrap();
    let remote_only = LocalCallTranscriber::for_phone_call(service.clone(), OWNER);
    assert_eq!(
        remote_only
            .transcribe_16khz_pcm(&[1; 32_000])
            .await
            .unwrap(),
        "hola mundo"
    );
}

fn synthetic_voiced_buffer(segments_ms: &[(usize, f32)]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut sample_index = 0usize;
    for &(ms, amp) in segments_ms {
        let count = (DICTATION_SAMPLE_RATE_HZ as usize) * ms / 1000;
        for _ in 0..count {
            let t = sample_index as f32 / DICTATION_SAMPLE_RATE_HZ as f32;
            let s = if amp > 0.0 {
                amp * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
            } else {
                0.0
            };
            out.push(s);
            sample_index += 1;
        }
    }
    out
}

#[test]
fn split_pause_segments_splits_bilingual_clauses_and_preserves_noisy_speech() {
    // 3 clauses (4.0 s, 4.5 s, 4.0 s) separated by 160 ms pauses -> 3 spans.
    let clean = synthetic_voiced_buffer(&[
        (4_000, 0.14),
        (160, 0.0),
        (4_500, 0.14),
        (160, 0.0),
        (4_000, 0.14),
    ]);
    let spans = audio::split_pause_segments(&clean);
    assert_eq!(
        spans.len(),
        3,
        "expected 3 clause spans across two 160 ms pauses, got {spans:?}"
    );
    assert_eq!(spans[0].0, 0);
    assert_eq!(spans[2].1, clean.len());
    for pair in spans.windows(2) {
        assert!(pair[0].0 < pair[0].1 && pair[1].0 < pair[1].1);
        assert!(pair[0].1 >= pair[1].0, "adjacent spans must not skip audio");
    }

    // Adding continuous -26 dBFS background noise (+6 dB SNR) keeps noise floor above -38 dBFS,
    // so noisy speech must NEVER be chopped mid-utterance.
    let mut noisy = clean.clone();
    for (idx, sample) in noisy.iter_mut().enumerate() {
        let t = idx as f32 / DICTATION_SAMPLE_RATE_HZ as f32;
        *sample =
            (*sample + 0.07 * (2.0 * std::f32::consts::PI * 130.0 * t).sin()).clamp(-1.0, 1.0);
    }
    let noisy_spans = audio::split_pause_segments(&noisy);
    assert_eq!(
        noisy_spans,
        vec![(0, noisy.len())],
        "continuous cafe/street noise above -38 dBFS must stay one untouched span"
    );
}

#[test]
fn split_pause_segments_handles_short_clauses_tight_pauses_and_deepest_valley_nms() {
    // 1. Short 2.0 s EN -> 80 ms silence -> 2.0 s ES must split cleanly into 2 spans.
    let short_switch = synthetic_voiced_buffer(&[(2_000, 0.14), (80, 0.0), (2_000, 0.14)]);
    let short_spans = audio::split_pause_segments(&short_switch);
    assert_eq!(
        short_spans.len(),
        2,
        "expected 2 spans across an 80 ms pause between 2.0 s clauses, got {short_spans:?}"
    );
    assert_eq!(short_spans[0].0, 0);
    assert_eq!(short_spans[1].1, short_switch.len());

    // 2. Shallow 90 ms breath (-40 dBFS, amp ~0.014) at 2.6 s followed 0.8 s later by a deep
    //    140 ms silence at 3.4 s: deepest-valley NMS must choose the 3.4 s pause, not the earlier
    //    shallow dip.
    let nms_buf = synthetic_voiced_buffer(&[
        (2_600, 0.14),
        (90, 0.014),
        (710, 0.14),
        (140, 0.0),
        (3_000, 0.14),
    ]);
    let nms_spans = audio::split_pause_segments(&nms_buf);
    assert_eq!(
        nms_spans.len(),
        2,
        "expected deepest-valley NMS to pick only the deep 3.4 s pause, got {nms_spans:?}"
    );
    let split_center_ms =
        ((nms_spans[0].1 + nms_spans[1].0) / 2) * 1000 / DICTATION_SAMPLE_RATE_HZ as usize;
    assert!(
        (3_350..=3_600).contains(&split_center_ms),
        "expected split center near 3470 ms (deep silence), got {split_center_ms} ms"
    );

    // 3. Outer zero-padding (250 ms leading/trailing) must not create spurious boundary cuts or
    //    allow a split less than 1.0 s before actual speech ends.
    let padded_short = synthetic_voiced_buffer(&[(250, 0.0), (2_200, 0.14), (250, 0.0)]);
    assert_eq!(
        audio::split_pause_segments(&padded_short),
        vec![(0, padded_short.len())],
        "outer zero-padding around a single clause must stay one span"
    );
    let padded_tiny_tail = synthetic_voiced_buffer(&[
        (250, 0.0),
        (2_400, 0.14),
        (100, 0.0),
        (800, 0.14),
        (250, 0.0),
    ]);
    assert_eq!(
        audio::split_pause_segments(&padded_tiny_tail),
        vec![(0, padded_tiny_tail.len())],
        "trailing outer silence must not count toward MIN_TAIL_FRAMES"
    );
}

#[test]
fn parakeet_multilang_splits_clauses_only_when_multiple_languages_allowed() {
    let bilingual = synthetic_voiced_buffer(&[
        (4_000, 0.14),
        (160, 0.0),
        (4_500, 0.14),
        (160, 0.0),
        (4_000, 0.14),
    ]);
    let single = languages::RecognitionLanguages::Only(vec!["en".into()]);
    assert_eq!(
        parakeet::decode_spans_for_languages(&bilingual, &single),
        vec![(0, bilingual.len())],
        "single-language dictation must keep whole-utterance decoding"
    );

    let dual = languages::RecognitionLanguages::Only(vec!["en".into(), "es".into()]);
    assert_eq!(
        parakeet::decode_spans_for_languages(&bilingual, &dual).len(),
        3,
        "bilingual dictation must split on inter-clause pauses to prevent Conformer language bleed"
    );

    assert_eq!(
        parakeet::decode_spans_for_languages(&bilingual, &languages::RecognitionLanguages::Auto)
            .len(),
        3,
        "auto-detect dictation must also split pause-separated clauses"
    );
}

#[test]
fn whisper_single_pass_resolution_never_loops_over_clauses() {
    let mut calls = 0usize;
    let detected = engine::resolve_whisper_language(
        &languages::RecognitionLanguages::Only(vec!["en".into(), "es".into()]),
        |candidates| {
            calls += 1;
            assert_eq!(candidates, &["en", "es"]);
            Ok("es".to_string())
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(detected.as_deref(), Some("es"));
}

// tracker 1136: the speech library held only the build computer's instructions, and the kernel ended on other processors.
#[test]
fn the_speech_library_runs_the_part_for_this_processor() {
    let part = engine::speech_processor();
    // What the part that really runs was compiled with, in its own words ("AVX2 = 1").
    let runs = whisper_rs::print_system_info();
    let has = |name: &str| runs.contains(&format!("{name} = 1"));
    eprintln!("speech processor part: {part}; {runs}");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        assert!(["plain", "sse42", "avx2", "avxvnni", "avx512", "avx512bf16"].contains(&part));
        assert_eq!(has("SSE3"), part != "plain", "{part}: {runs}");
        assert_eq!(has("AVX2"), part.starts_with("avx"), "{part}: {runs}");
        assert_eq!(has("AVX512"), part.starts_with("avx512"), "{part}: {runs}");
        assert_eq!(has("AVX512_BF16"), part == "avx512bf16", "{part}: {runs}");
        // Never more than this processor has, and never the slow part where it has more.
        assert_eq!(
            has("AVX2"),
            is_x86_feature_detected!("avx2")
                && is_x86_feature_detected!("fma")
                && is_x86_feature_detected!("bmi2")
                && is_x86_feature_detected!("f16c")
        );
        if has("AVX512") {
            assert!(is_x86_feature_detected!("avx512vnni"));
            assert!(is_x86_feature_detected!("avx512vbmi"));
        }
    }
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        assert_eq!(part, "plain");
        assert!(!has("AVX"), "{runs}");
    }
}

#[test]
fn row2441_idle_same_owner_upload_gives_way_without_evicting_active() {
    use std::time::{Duration, Instant};

    let mut uploads = AudioUploads::default();
    let t0 = Instant::now();
    let chunk = pcm_base64(10);

    // 1. Four actively receiving uploads (< 2 s untouched) must still reject a 5th with Busy.
    for (idx, id) in ["a", "b", "c", "d"].iter().enumerate() {
        uploads
            .append_at(
                OWNER,
                id,
                0,
                &chunk,
                t0 + Duration::from_millis(idx as u64 * 200),
            )
            .unwrap();
    }
    assert_eq!(
        uploads.append_at(OWNER, "active-5", 0, &chunk, t0 + Duration::from_secs(1)),
        Err(AudioError::Busy),
        "must never evict uploads that are still actively receiving audio"
    );

    // 2. Keep "a" actively receiving at t+1.8 s while "b", "c", "d" stay untouched since t+0.2..0.6 s.
    //    At t+2.7 s, "b" has been untouched longest (2.5 s >= 2 s) while "a" is active (0.9 s).
    //    A 5th upload must evict "b" (NOT "a").
    uploads
        .append_at(OWNER, "a", 20, &chunk, t0 + Duration::from_millis(1800))
        .unwrap();
    uploads
        .append_at(OWNER, "e", 0, &chunk, t0 + Duration::from_millis(2700))
        .expect("oldest untouched same-owner upload must give way");
    assert_eq!(
        uploads.take(OWNER, "b"),
        Err(AudioError::Unknown),
        "oldest untouched upload 'b' must have been evicted"
    );
    assert_eq!(
        uploads.take(OWNER, "a").map(|bytes| bytes.len()),
        Ok(40),
        "active upload 'a' must remain intact"
    );

    // 3. Another owner's untouched uploads must NEVER be evicted for a different owner.
    let mut cross_owner = AudioUploads::default();
    for id in ["o1", "o2", "o3", "o4"] {
        cross_owner
            .append_at("other-user", id, 0, &chunk, t0)
            .unwrap();
    }
    assert_eq!(
        cross_owner.append_at(OWNER, "mine", 0, &chunk, t0 + Duration::from_secs(10)),
        Err(AudioError::Busy),
        "must never evict another owner's uploads"
    );

    // 4. Ten abandoned uploads in a row (each untouched >= 2 s before its slot is needed),
    //    followed by a good 11th recording: every press succeeds and the 11th holds its full PCM.
    let mut seq = AudioUploads::default();
    for i in 0..10u64 {
        let now = t0 + Duration::from_millis(i * 700);
        seq.append_at(OWNER, &format!("x-cancel-{i}"), 0, &chunk, now)
            .unwrap_or_else(|err| panic!("cancel upload #{i} failed unexpectedly: {err:?}"));
    }
    let good_time = t0 + Duration::from_millis(10 * 700);
    seq.append_at(OWNER, "good-final", 0, &chunk, good_time)
        .expect("good recording after 10 abandoned uploads must succeed");
    seq.append_at(
        OWNER,
        "good-final",
        20,
        &chunk,
        good_time + Duration::from_millis(250),
    )
    .expect("subsequent chunk of good recording must succeed");
    assert_eq!(seq.take(OWNER, "good-final").unwrap().len(), 40);
}

#[tokio::test]
async fn row2441_discard_audio_frees_slot_immediately_for_ten_cancels_then_good() {
    let dir = crate::test_temp_dir::TestTempDir::new("dictation-row2441-discard");
    std::fs::write(dir.path().join("model.bin"), MODEL_BYTES).unwrap();
    let (svc, _engine) = service(
        dir.path(),
        spec_for("http://127.0.0.1:9/m".into(), MODEL_BYTES),
        "eleventh press transcribed",
    );
    svc.handle_with_vault(
        OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Local,
            origin: None,
        },
        None,
    )
    .await
    .unwrap();

    let chunk = pcm_base64(16_000);
    for i in 0..10 {
        let id = format!("cancel-{i}");
        svc.handle_with_vault(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: id.clone(),
                offset: 0,
                pcm_base64: chunk.clone(),
            },
            None,
        )
        .await
        .expect("append must succeed");
        let res = svc
            .handle_with_vault(
                OWNER,
                DictationCommand::DiscardAudio {
                    upload_id: id.clone(),
                },
                None,
            )
            .await
            .expect("discard must succeed");
        assert_eq!(res, DictationResult::AudioDiscarded { upload_id: id });
    }

    svc.handle_with_vault(
        OWNER,
        DictationCommand::AppendAudio {
            upload_id: "good-11".into(),
            offset: 0,
            pcm_base64: chunk,
        },
        None,
    )
    .await
    .expect("good append after ten discards must succeed");
    let transcript = svc
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "good-11".into(),
                context: None,
            },
            None,
        )
        .await
        .expect("transcribe must succeed");
    assert_eq!(
        transcript,
        DictationResult::Transcript {
            text: "eleventh press transcribed".into(),
            language: "en".into(),
        }
    );
}
