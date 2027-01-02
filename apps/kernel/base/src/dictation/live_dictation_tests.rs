// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1397 live dictation tests: remote OpenAI/ElevenLabs streaming partials over pooled
//! keep-alive HTTP with LocalAgreement-2 stabilization, shared Voice Vault key lookup,
//! non-blocking single-flight concurrency, and non-blanking silence handling.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::languages::RecognitionLanguages;
use super::*;
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::local::DictationProvider;
use crate::test_support::TestTempDir;

const OWNER: &str = "user-live-dictation";

struct UnusedLocalEngine;

impl SpeechEngine for UnusedLocalEngine {
    fn transcribe(
        &self,
        _model: &Path,
        _samples: &[f32],
        _languages: &languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        Err("local engine should not run during remote live dictation".into())
    }
    fn release(&self) {}
}

type RecordedRequests = Vec<(String, Vec<u8>)>;
type ScriptedServer = (
    String,
    Arc<AtomicUsize>,
    std::thread::JoinHandle<RecordedRequests>,
);

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<(String, Vec<u8>)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read_exact(&mut byte) {
            Ok(()) => head.push(byte[0]),
            Err(_) => return None,
        }
    }
    let head_str = String::from_utf8_lossy(&head).into_owned();
    let content_len = head_str
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 && stream.read_exact(&mut body).is_err() {
        return None;
    }
    Some((head_str, body))
}

fn scripted_keep_alive_server(replies: Vec<(Duration, String)>) -> ScriptedServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_thread = accepts.clone();
    let handle = std::thread::spawn(move || {
        let mut received = Vec::new();
        let mut idx = 0usize;
        while idx < replies.len() {
            let (mut stream, _) = listener.accept().unwrap();
            accepts_thread.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            while idx < replies.len() {
                let Some((head, req_body)) = read_http_request(&mut stream) else {
                    break;
                };
                let (delay, ref body) = replies[idx];
                idx += 1;
                received.push((head, req_body));
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.flush();
            }
        }
        received
    });
    (url, accepts, handle)
}

fn live_remote_service(
    name: &str,
    url: String,
    store_key: Option<(&str, &str)>,
    unlock: bool,
) -> (
    TestTempDir,
    Arc<DictationService>,
    UserCredentialVaultConfig,
) {
    let dir = TestTempDir::new(&format!("dictation-live-{name}"));
    let mut service = DictationService::with_parts(
        dir.path().to_path_buf(),
        ModelSpec {
            id: "test-model".into(),
            file_name: "model.bin".into(),
            url: "http://127.0.0.1:1/unused".into(),
            sha256: "0".repeat(64),
            size_bytes: 64,
        },
        Arc::new(UnusedLocalEngine),
    );
    Arc::get_mut(&mut service).unwrap().services = remote::SpeechServices::for_test(url);
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("dictation-live-{name}"),
        path: dir.path().join("vault.json").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    if unlock || store_key.is_some() {
        crate::secret::unlock_chariox_encrypted_vault(
            &vault.path,
            "synthetic-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
    }
    if let Some((key_name, value)) = store_key {
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
            .unwrap()
            .set_vault_secret(key_name, value)
            .unwrap();
    }
    if !unlock {
        crate::secret::lock_chariox_encrypted_vault(Path::new(&vault.path)).unwrap();
    }
    (dir, service, vault)
}

fn pcm_tone(duration_ms: usize, amplitude: i16) -> Vec<u8> {
    let samples = (DICTATION_SAMPLE_RATE_HZ as usize * duration_ms) / 1000;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let phase = (i as f32 * 440.0 * std::f32::consts::TAU) / (DICTATION_SAMPLE_RATE_HZ as f32);
        let sample = (phase.sin() * amplitude as f32).round() as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

async fn append(
    service: &Arc<DictationService>,
    owner: &str,
    upload_id: &str,
    offset: u64,
    pcm: &[u8],
) {
    use base64::Engine as _;
    service
        .handle(
            owner,
            DictationCommand::AppendAudio {
                upload_id: upload_id.into(),
                offset,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(pcm),
            },
        )
        .await
        .unwrap();
}

async fn request_partial(
    service: &Arc<DictationService>,
    owner: &str,
    upload_id: &str,
    vault: &UserCredentialVaultConfig,
) -> Result<DictationResult, DaemonError> {
    service
        .handle_with_vault(
            owner,
            DictationCommand::TranscribePartial {
                upload_id: upload_id.into(),
                context: None,
            },
            Some(vault.clone()),
        )
        .await
}

#[tokio::test]
async fn remote_transcribe_partial_streams_incremental_text_with_local_agreement_and_reuses_keep_alive(
) {
    let (url, accepts, server) = scripted_keep_alive_server(vec![
        (Duration::ZERO, r#"{"text":"hello"}"#.into()),
        (Duration::ZERO, r#"{"text":"hello world"}"#.into()),
        (Duration::ZERO, r#"{"text":"hello world how are"}"#.into()),
        (
            Duration::ZERO,
            r#"{"text":"hello world how are you?"}"#.into(),
        ),
    ]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "incremental",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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

    let one_sec = pcm_tone(1000, 4000);
    let half_sec = pcm_tone(500, 4000);

    // 1.0 s -> first live partial ("hello").
    append(&service, OWNER, "live-1", 0, &one_sec).await;
    let DictationResult::PartialTranscript {
        text,
        stable_prefix,
        processed_bytes,
        ..
    } = request_partial(&service, OWNER, "live-1", &vault)
        .await
        .unwrap()
    else {
        panic!("expected PartialTranscript");
    };
    assert_eq!(text, "hello");
    assert_eq!(stable_prefix, "");
    assert_eq!(processed_bytes, 32_000);

    // +0.5 s (48 KB, delta < 32 KB remote cadence) -> cached, zero extra HTTP request.
    append(&service, OWNER, "live-1", 32_000, &half_sec).await;
    let DictationResult::PartialTranscript {
        text,
        processed_bytes,
        ..
    } = request_partial(&service, OWNER, "live-1", &vault)
        .await
        .unwrap()
    else {
        panic!("expected cached PartialTranscript");
    };
    assert_eq!(text, "hello");
    assert_eq!(processed_bytes, 32_000);

    // +0.5 s (64 KB, delta == 32 KB) -> second live partial ("hello world", stable "hello").
    append(&service, OWNER, "live-1", 48_000, &half_sec).await;
    let DictationResult::PartialTranscript {
        text,
        stable_prefix,
        processed_bytes,
        ..
    } = request_partial(&service, OWNER, "live-1", &vault)
        .await
        .unwrap()
    else {
        panic!("expected second PartialTranscript");
    };
    assert_eq!(text, "hello world");
    assert_eq!(stable_prefix, "hello");
    assert_eq!(processed_bytes, 64_000);

    // +1.0 s (96 KB) -> third live partial ("hello world how are", stable "hello world").
    append(&service, OWNER, "live-1", 64_000, &one_sec).await;
    let DictationResult::PartialTranscript {
        text,
        stable_prefix,
        processed_bytes,
        ..
    } = request_partial(&service, OWNER, "live-1", &vault)
        .await
        .unwrap()
    else {
        panic!("expected third PartialTranscript");
    };
    assert_eq!(text, "hello world how are");
    assert_eq!(stable_prefix, "hello world");
    assert_eq!(processed_bytes, 96_000);

    // Final Stop -> full refined transcript without consuming early.
    let DictationResult::Transcript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "live-1".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(text, "hello world how are you?");

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "remote partials and final transcribe must share one pooled keep-alive connection"
    );
}

#[tokio::test]
async fn remote_transcribe_partial_uses_dictation_vault_key_and_isolates_owners() {
    let (url, accepts, server) = scripted_keep_alive_server(vec![
        (Duration::ZERO, r#"{"text":"hola mundo"}"#.into()),
        (Duration::ZERO, r#"{"text":"hola mundo final"}"#.into()),
    ]);
    let dictation_key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "dictation-only-key",
        url,
        Some((&dictation_key, "synthetic-dictation-openai-key")),
        true,
    );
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

    let one_sec = pcm_tone(1000, 4000);
    append(&service, OWNER, "es-1", 0, &one_sec).await;
    let DictationResult::PartialTranscript { text, .. } =
        request_partial(&service, OWNER, "es-1", &vault)
            .await
            .unwrap()
    else {
        panic!("expected PartialTranscript using dictation Vault key");
    };
    assert_eq!(text, "hola mundo");

    // Final Stop must resolve the same dictation Vault key end-to-end.
    let DictationResult::Transcript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "es-1".into(),
                context: None,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript using dictation Vault key");
    };
    assert_eq!(text, "hola mundo final");

    // Different user must not borrow OWNER's dictation Vault key for either partials or final Stop.
    append(&service, "other-user", "es-2", 0, &one_sec).await;
    let err = request_partial(&service, "other-user", "es-2", &vault)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DaemonError::RelayTransport { ref code, .. } if code == "dictation_partial_unsupported"),
        "expected owner-isolated refusal without key, got {err:?}"
    );
    let final_err = service
        .handle_with_vault(
            "other-user",
            DictationCommand::Transcribe {
                upload_id: "es-2".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(final_err, DaemonError::RelayTransport { ref code, .. } if code == "dictation_no_key"),
        "expected owner-isolated final refusal without key, got {final_err:?}"
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(accepts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn remote_transcribe_partial_preserves_streamed_text_on_empty_or_silent_pass() {
    let (url, _accepts, server) = scripted_keep_alive_server(vec![
        (Duration::ZERO, r#"{"text":"hola mundo"}"#.into()),
        (Duration::ZERO, r#"{"text":""}"#.into()),
    ]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) =
        live_remote_service("no-blank", url, Some((&key, "synthetic-openai-key")), true);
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

    // Pure silence from start -> 0 HTTP requests, empty hypothesis.
    let silent = pcm_tone(1000, 40);
    append(&service, OWNER, "silent-only", 0, &silent).await;
    let DictationResult::PartialTranscript { text, .. } =
        request_partial(&service, OWNER, "silent-only", &vault)
            .await
            .unwrap()
    else {
        panic!("expected empty PartialTranscript for silence");
    };
    assert!(text.is_empty());

    // Spoken audio followed by an empty provider reply must NOT blank out streamed text.
    let one_sec = pcm_tone(1000, 4000);
    append(&service, OWNER, "keep-text", 0, &one_sec).await;
    let DictationResult::PartialTranscript { text, .. } =
        request_partial(&service, OWNER, "keep-text", &vault)
            .await
            .unwrap()
    else {
        panic!("expected initial PartialTranscript");
    };
    assert_eq!(text, "hola mundo");

    append(&service, OWNER, "keep-text", 32_000, &one_sec).await;
    let DictationResult::PartialTranscript { text, .. } =
        request_partial(&service, OWNER, "keep-text", &vault)
            .await
            .unwrap()
    else {
        panic!("expected non-blanking PartialTranscript");
    };
    assert_eq!(
        text, "hola mundo",
        "empty remote partial must never blank out already-streamed words"
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn remote_transcribe_partial_is_non_blocking_when_another_partial_is_in_flight() {
    let (url, _accepts, server) = scripted_keep_alive_server(vec![
        (Duration::ZERO, r#"{"text":"first words"}"#.into()),
        (
            Duration::from_millis(180),
            r#"{"text":"first words next"}"#.into(),
        ),
    ]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "nonblocking",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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

    let one_sec = pcm_tone(1000, 4000);
    append(&service, OWNER, "nb-1", 0, &one_sec).await;
    let _ = request_partial(&service, OWNER, "nb-1", &vault)
        .await
        .unwrap();

    append(&service, OWNER, "nb-1", 32_000, &one_sec).await;
    let svc_bg = service.clone();
    let vault_bg = vault.clone();
    let inflight =
        tokio::spawn(async move { request_partial(&svc_bg, OWNER, "nb-1", &vault_bg).await });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let started = Instant::now();
    let DictationResult::PartialTranscript { text, .. } =
        request_partial(&service, OWNER, "nb-1", &vault)
            .await
            .unwrap()
    else {
        panic!("expected cached PartialTranscript while in-flight");
    };
    assert_eq!(text, "first words");
    assert!(
        started.elapsed() < Duration::from_millis(80),
        "concurrent partial must return cached text immediately without queuing behind in-flight HTTP"
    );

    let DictationResult::PartialTranscript { text, .. } = inflight.await.unwrap().unwrap() else {
        panic!("expected completed second PartialTranscript");
    };
    assert_eq!(text, "first words next");
    let _ = server.join().unwrap();
}

#[tokio::test]
async fn remote_transcribe_partial_locked_vault_refuses_without_consuming_upload() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "locked-vault",
        url,
        Some((&key, "synthetic-openai-key")),
        false,
    );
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

    let one_sec = pcm_tone(1000, 4000);
    append(&service, OWNER, "locked-1", 0, &one_sec).await;
    let err = request_partial(&service, OWNER, "locked-1", &vault)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DaemonError::RelayTransport { ref code, .. } if code == "dictation_partial_unsupported"),
        "locked Vault must refuse partial without popping prompt, got {err:?}"
    );
    assert_eq!(
        service.lock().uploads.snapshot(OWNER, "locked-1").unwrap(),
        one_sec
    );
}

#[test]
fn split_remote_pcm_chunks_preserves_short_splits_noisy_pauses_and_continuous_speech() {
    // 1. Short audio (<= 20 s) stays a single chunk with zero split overhead.
    let short = pcm_tone(12_000, 4_000);
    let short_chunks = remote::split_remote_pcm_chunks(&short);
    assert_eq!(short_chunks.len(), 1);
    assert_eq!(short_chunks[0].len(), short.len());

    // 2. Continuous 45 s speech with no pauses splits into <= 20 s chunks with zero dropped bytes.
    let continuous = pcm_tone(45_000, 4_000);
    let cont_chunks = remote::split_remote_pcm_chunks(&continuous);
    assert_eq!(cont_chunks.len(), 3);
    assert_eq!(
        cont_chunks.iter().map(|c| c.len()).sum::<usize>(),
        continuous.len()
    );
    for chunk in &cont_chunks {
        assert!(
            chunk.len() <= 20 * 32_000,
            "chunk exceeded 20 s max: {} bytes",
            chunk.len()
        );
    }

    // 3. Exact en_long4 4-sentence timing (4.32s + 0.5s + 5.76s + 0.5s + 10.56s + 0.5s + 11.42s = 33.56s)
    //    with realistic -38 dBFS room noise during pauses splits cleanly inside the 10.83s and 21.89s pauses.
    let pause = pcm_tone(500, 400); // ~ -38 dBFS room floor during 500 ms pause
    let mut long4 = Vec::new();
    long4.extend_from_slice(&pcm_tone(4_320, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(5_760, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(10_560, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(11_420, 4_000));

    let chunks = remote::split_remote_pcm_chunks(&long4);
    assert_eq!(
        chunks.len(),
        3,
        "expected 3 pause-aligned chunks for 33.56 s clip"
    );
    assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), long4.len());
    let first_ms = chunks[0].len() / 32;
    let second_ms = chunks[1].len() / 32;
    let third_ms = chunks[2].len() / 32;
    assert!(
        (10_580..=11_080).contains(&first_ms),
        "first split should land in 10.58..11.08s pause, got {first_ms}ms"
    );
    assert!(
        (10_500..=11_600).contains(&second_ms),
        "second chunk should span S3 (~11s), got {second_ms}ms"
    );
    assert!(
        (11_100..=12_000).contains(&third_ms),
        "third chunk should span S4 (~11.6s), got {third_ms}ms"
    );
}

#[tokio::test]
async fn remote_transcribe_chunks_long_multi_sentence_audio_at_pauses_over_keep_alive() {
    let s1_s2 = "Many people don't think about them as dinosaurs because they have feathers and can fly. The cabbage juice changes color depending on how acidic or basic alkaline the chemical is.";
    let s3 = "However due to the slow communication channels styles in the west could lag behind by 25 to 30 year.";
    let s4 = "The hospital has followed protocol for infection control including separating the patient from others to prevent possible infection of others.";
    let (url, accepts, server) = scripted_keep_alive_server(vec![
        (
            Duration::ZERO,
            serde_json::json!({ "text": s1_s2 }).to_string(),
        ),
        (
            Duration::ZERO,
            serde_json::json!({ "text": s3 }).to_string(),
        ),
        (
            Duration::ZERO,
            serde_json::json!({ "text": s4 }).to_string(),
        ),
    ]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "long4-chunked",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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

    // Build exact 33.56 s 4-sentence PCM layout with -38 dBFS room-floor pauses.
    let pause = pcm_tone(500, 400);
    let mut long4 = Vec::new();
    long4.extend_from_slice(&pcm_tone(4_320, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(5_760, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(10_560, 4_000));
    long4.extend_from_slice(&pause);
    long4.extend_from_slice(&pcm_tone(11_420, 4_000));

    let mut offset = 0u64;
    for slice in long4.chunks(256 * 1024) {
        append(&service, OWNER, "long4-remote", offset, slice).await;
        offset += slice.len() as u64;
    }

    let DictationResult::Transcript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "long4-remote".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(text, format!("{s1_s2} {s3} {s4}"));
    assert_eq!(text.matches("cabbage juice").count(), 1);
    assert_eq!(text.matches("communication channels").count(), 1);
    assert_eq!(text.matches("infection control").count(), 1);

    let received = server.join().unwrap();
    assert_eq!(
        received.len(),
        3,
        "33.56 s clip must dispatch as 3 bounded <=20 s WAV requests"
    );
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "all 3 chunked final requests must reuse 1 pooled keep-alive connection"
    );
    for (idx, (_head, body)) in received.iter().enumerate() {
        assert!(
            body.len() <= 20 * 32_000 + 2048,
            "chunk {idx} HTTP body exceeded 20 s WAV bound: {} bytes",
            body.len()
        );
    }
}

#[tokio::test]
#[ignore = "live b3 Whisper en_long4 proof: set CHARIOX_EN_LONG4_WAV and CHARIOX_WHISPER_MODEL"]
async fn live_whisper_en_long4_transcribes_all_four_sentences() {
    let wav_path = std::env::var("CHARIOX_EN_LONG4_WAV").expect("set CHARIOX_EN_LONG4_WAV");
    let model_path = std::env::var("CHARIOX_WHISPER_MODEL").expect("set CHARIOX_WHISPER_MODEL");
    let wav_bytes = std::fs::read(&wav_path).expect("read en_long4 wav");
    assert!(wav_bytes.len() > 44 && &wav_bytes[..4] == b"RIFF");
    let pcm = &wav_bytes[44..];

    let dir = TestTempDir::new("dictation-live-en-long4");
    let spec = ModelSpec {
        id: "whisper-base-q5_1".into(),
        file_name: "ggml-base-q5_1.bin".into(),
        url: "http://127.0.0.1:1/unused".into(),
        sha256: "0".repeat(64),
        size_bytes: std::fs::metadata(&model_path).unwrap().len(),
    };
    std::os::unix::fs::symlink(&model_path, spec.path(dir.path())).unwrap();
    let service = DictationService::with_parts(
        dir.path().to_path_buf(),
        spec,
        Arc::new(WhisperEngine::default()),
    );
    service
        .handle(
            OWNER,
            DictationCommand::SetLanguages {
                languages: vec!["en".into()],
                auto_detect: false,
            },
        )
        .await
        .unwrap();

    // Stream 2 s increments through AppendAudio + TranscribePartial (crossing 30 s) then final Transcribe.
    let mut offset = 0u64;
    let mut last_partial = String::new();
    for chunk in pcm.chunks(64_000) {
        append(&service, OWNER, "en-long4-live", offset, chunk).await;
        offset += chunk.len() as u64;
        let partial = service
            .transcribe_partial(OWNER, "en-long4-live")
            .await
            .unwrap();
        last_partial = partial.text;
    }
    let DictationResult::Transcript {
        text: final_text, ..
    } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "en-long4-live".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };

    eprintln!(
        "EN_LONG4_LAST_PARTIAL ({} words): {last_partial}",
        last_partial.split_whitespace().count()
    );
    eprintln!(
        "EN_LONG4_FINAL ({} words): {final_text}",
        final_text.split_whitespace().count()
    );

    let lower_final = final_text.to_lowercase();
    assert!(
        lower_final.contains("dinosaurs"),
        "missing sentence 1 in final: {final_text:?}"
    );
    assert!(
        lower_final.contains("cabbage juice"),
        "missing sentence 2 in final: {final_text:?}"
    );
    assert!(
        lower_final.contains("communication channels"),
        "missing sentence 3 in final: {final_text:?}"
    );
    assert!(
        lower_final.contains("infection control"),
        "missing sentence 4 in final: {final_text:?}"
    );
    assert_eq!(lower_final.matches("cabbage juice").count(), 1);
    assert_eq!(lower_final.matches("communication channels").count(), 1);
    assert_eq!(lower_final.matches("infection control").count(), 1);

    let lower_partial = last_partial.to_lowercase();
    assert!(
        lower_partial.contains("dinosaurs")
            && lower_partial.contains("cabbage juice")
            && lower_partial.contains("communication channels")
            && lower_partial.contains("infection control"),
        "live partial stream dropped a sentence: {last_partial:?}"
    );
    assert_eq!(
        lower_partial.matches("cabbage juice").count(),
        1,
        "live partial stream repeated sentence 2: {last_partial:?}"
    );
    assert_eq!(
        lower_partial.matches("communication channels").count(),
        1,
        "live partial stream repeated sentence 3: {last_partial:?}"
    );
}

#[tokio::test]
async fn remote_quiet_noise_gate_rejects_room_floor_and_clicks_while_agc_lifts_soft_speech() {
    // 1. Ambient room noise (-45 dBFS, 1.0 s) and brief 40 ms click (2 active frames < 3)
    //    must be rejected locally by trim_remote_pcm without touching HTTP.
    let room_floor = pcm_tone(1_000, 260); // sine amplitude 260 => ~ -45.0 dBFS RMS, peak -42.0 dBFS
    assert!(
        remote::trim_remote_pcm(&room_floor).is_none(),
        "-45 dBFS room floor must be gated locally"
    );

    let mut short_click = vec![0u8; 32_000];
    let click_40ms = pcm_tone(40, 2_000);
    short_click[6_400..6_400 + click_40ms.len()].copy_from_slice(&click_40ms);
    assert!(
        remote::trim_remote_pcm(&short_click).is_none(),
        "sub-60 ms (2-frame) click must be gated locally"
    );

    // 2. Soft real AC speech (-28.7 dBFS, modeling 03-soft) must pass the gate and be lifted
    //    toward -18 dBFS by remote AGC before WAV upload.
    let soft_speech = pcm_tone(1_200, 1_700); // sine amplitude 1700 => ~ -28.7 dBFS RMS
    let before_db = streaming::pcm16_rms_dbfs(&soft_speech);
    assert!(
        (-29.5..=-27.5).contains(&before_db),
        "expected ~ -28.7 dBFS input, got {before_db:.2}"
    );

    let (url, accepts, server) = scripted_keep_alive_server(vec![(
        Duration::ZERO,
        r#"{"text":"This is soft English speech."}"#.to_string(),
    )]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "remote-agc-soft",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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
    append(&service, OWNER, "soft-1", 0, &soft_speech).await;
    let DictationResult::Transcript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "soft-1".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(text, "This is soft English speech.");
    assert_eq!(accepts.load(Ordering::SeqCst), 1);

    let received = server.join().unwrap();
    let body = &received[0].1;
    let wav_pos = body.windows(4).position(|w| w == b"RIFF").unwrap();
    let data_len =
        u32::from_le_bytes(body[wav_pos + 40..wav_pos + 44].try_into().unwrap()) as usize;
    let uploaded_pcm = &body[wav_pos + 44..wav_pos + 44 + data_len];
    let after_db = streaming::pcm16_rms_dbfs(uploaded_pcm);
    assert!(
        (-19.5..=-16.5).contains(&after_db),
        "expected remote AGC to lift -28.7 dBFS soft speech near -18 dBFS, got {after_db:.2} dBFS"
    );
}

struct CountingLocalEngine {
    warm_calls: AtomicUsize,
    transcribe_calls: AtomicUsize,
}

impl SpeechEngine for CountingLocalEngine {
    fn warm(&self, _model: &Path) -> Result<(), String> {
        self.warm_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn transcribe(
        &self,
        _model: &Path,
        _samples: &[f32],
        _languages: &languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Transcription {
            text: "local speech".into(),
            language: "en".into(),
        })
    }

    fn release(&self) {}
}

#[tokio::test]
async fn remote_multi_language_constrains_openai_prompt_filters_unexpected_script_without_local_lid(
) {
    // 1. Without a local Whisper model ready: OpenAI receives a language-constraint prompt for
    //    Only(["en", "es"]), preserves Spanish text, and drops non-Latin phantom hallucinations.
    let (url, _accepts, server) = scripted_keep_alive_server(vec![
        (
            Duration::ZERO,
            r#"{"text":"¿Esto parece tener sentido?"}"#.to_string(),
        ),
        (
            Duration::ZERO,
            r#"{"text":"ご視聴ありがとうございました"}"#.to_string(),
        ),
    ]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "multi-lang-prompt",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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
        .handle(
            OWNER,
            DictationCommand::SetLanguages {
                languages: vec!["en".into(), "es".into()],
                auto_detect: false,
            },
        )
        .await
        .unwrap();

    let clip = pcm_tone(1_000, 4_000);
    append(&service, OWNER, "es-ok", 0, &clip).await;
    let DictationResult::Transcript { text: es_text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "es-ok".into(),
                context: None,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(es_text, "¿Esto parece tener sentido?");

    append(&service, OWNER, "cjk-halluc", 0, &clip).await;
    let DictationResult::Transcript {
        text: filtered_text,
        ..
    } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "cjk-halluc".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(
        filtered_text, "",
        "non-Latin hallucination must be dropped when only Latin languages (en/es) are configured"
    );

    let received = server.join().unwrap();
    let body0 = String::from_utf8_lossy(&received[0].1);
    assert!(
        body0.contains(
            "name=\"prompt\"\r\n\r\nTranscribe verbatim in English and Spanish, preserving switches between them.\r\n"
        ),
        "expected language constraint prompt in OpenAI request: {body0}"
    );
    assert!(
        !body0.contains("name=\"language\"\r\n"),
        "must not force a single language when multiple languages are configured"
    );

    // Non-Latin script stays allowed under Auto or when a non-Latin language is configured.
    assert_eq!(
        remote::filter_unexpected_script(
            "ご視聴ありがとうございました",
            &languages::RecognitionLanguages::Auto
        ),
        "ご視聴ありがとうございました"
    );
    assert_eq!(
        remote::filter_unexpected_script(
            "ご視聴ありがとうございました",
            &languages::RecognitionLanguages::Only(vec!["en".into(), "ja".into()])
        ),
        "ご視聴ありがとうございました"
    );

    // 2. Even when local Whisper is ready on host, remote OpenAI with Only(["en", "es"]) runs
    //    NO local guess before sending: audio goes straight to OpenAI with the hint prompt and
    //    no forced language field.
    let (url2, _accepts2, server2) = scripted_keep_alive_server(vec![(
        Duration::ZERO,
        r#"{"text":"Check the report y mándalo hoy."}"#.to_string(),
    )]);
    let dir2 = TestTempDir::new("dictation-live-no-local-lid");
    let spec2 = ModelSpec {
        id: "test-whisper".into(),
        file_name: "model.bin".into(),
        url: "http://127.0.0.1:1/unused".into(),
        sha256: "0".repeat(64),
        size_bytes: 16,
    };
    std::fs::write(spec2.path(dir2.path()), vec![0x5Au8; 16]).unwrap();
    let engine2 = Arc::new(CountingLocalEngine {
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
    });
    let mut service2 =
        DictationService::with_parts(dir2.path().to_path_buf(), spec2, engine2.clone());
    Arc::get_mut(&mut service2).unwrap().services = remote::SpeechServices::for_test(url2);
    let vault2 = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "dictation-live-no-local-lid".into(),
        path: dir2.path().join("vault.json").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault2.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault2.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault2)
        .unwrap()
        .set_vault_secret(&key, "synthetic-openai-key")
        .unwrap();
    service2
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: None,
            },
        )
        .await
        .unwrap();
    service2
        .handle(
            OWNER,
            DictationCommand::SetLanguages {
                languages: vec!["en".into(), "es".into()],
                auto_detect: false,
            },
        )
        .await
        .unwrap();

    // Multi-clause recording goes straight to OpenAI without touching the ready local model.
    let mut mixed_pcm = pcm_tone(2_200, 6_000);
    mixed_pcm.extend(vec![0u8; 120 * 32]);
    mixed_pcm.extend(pcm_tone(2_200, 6_000));
    let mut off = 0u64;
    for chunk in mixed_pcm.chunks(32_000) {
        append(&service2, OWNER, "no-lid-1", off, chunk).await;
        off += chunk.len() as u64;
    }
    let DictationResult::Transcript { text, language } = service2
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "no-lid-1".into(),
                context: None,
            },
            Some(vault2),
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "Check the report y mándalo hoy.");
    assert_eq!(language, "");
    assert_eq!(
        engine2.warm_calls.load(Ordering::SeqCst),
        0,
        "remote transcription must never warm local Whisper for LID"
    );
    assert_eq!(
        engine2.transcribe_calls.load(Ordering::SeqCst),
        0,
        "remote transcription must never invoke local Whisper before OpenAI"
    );
    let received2 = server2.join().unwrap();
    let body2 = String::from_utf8_lossy(&received2[0].1);
    assert!(
        !body2.contains("name=\"language\"\r\n"),
        "multi-language OpenAI request must NOT force a single language: {body2}"
    );
    assert!(
        body2.contains(
            "name=\"prompt\"\r\n\r\nTranscribe verbatim in English and Spanish, preserving switches between them.\r\n"
        ),
        "multi-language OpenAI request must send bilingual prompt: {body2}"
    );
}

#[tokio::test]
async fn local_whisper_silence_gate_and_no_speech_probability_cutoff() {
    // -55 dBFS room hiss (sine amp 80 => ~ -55.3 dBFS RMS, peak -52.2 dBFS) must be gated
    // BEFORE +18 dB AGC so local Whisper never decodes amplified room noise.
    let room_hiss = pcm_tone(1_000, 80);
    assert!(!engine::has_local_speech_pcm(&room_hiss));
    assert!(!engine::has_whisper_speech(&audio::pcm16_to_f32(
        &room_hiss
    )));

    // Soft speech (-28.7 dBFS) passes the local silence gate.
    let soft_speech = pcm_tone(1_000, 1_700);
    assert!(engine::has_local_speech_pcm(&soft_speech));
    assert!(engine::has_whisper_speech(&audio::pcm16_to_f32(
        &soft_speech
    )));

    // Segment no_speech_probability cutoff at 0.6.
    assert!(engine::should_keep_whisper_segment(0.0));
    assert!(engine::should_keep_whisper_segment(0.59));
    assert!(!engine::should_keep_whisper_segment(0.60));
    assert!(!engine::should_keep_whisper_segment(0.85));

    // End-to-end local Transcribe on -55 dBFS room hiss returns empty without invoking engine.
    let dir = TestTempDir::new("dictation-local-silence-gate");
    let spec = ModelSpec {
        id: "test-whisper".into(),
        file_name: "model.bin".into(),
        url: "http://127.0.0.1:1/unused".into(),
        sha256: "0".repeat(64),
        size_bytes: 16,
    };
    std::fs::write(spec.path(dir.path()), vec![0x5Au8; 16]).unwrap();
    let stub = Arc::new(CountingLocalEngine {
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
    });
    let service = DictationService::with_parts(dir.path().to_path_buf(), spec, stub.clone());
    append(&service, OWNER, "hiss-1", 0, &room_hiss).await;
    let DictationResult::Transcript { text, .. } = service
        .handle(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "hiss-1".into(),
                context: None,
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Transcript");
    };
    assert_eq!(text, "");
    assert_eq!(
        stub.transcribe_calls.load(Ordering::SeqCst),
        0,
        "local silence gate must short-circuit -55 dBFS room hiss before invoking engine"
    );
}

#[tokio::test]
async fn remote_and_local_agc_lift_minus_32_dbfs_speech_despite_tap_click_and_dc_offset() {
    // Model the live coffee-shop phone recording: ~3.1 s of quiet speech (-32.1 dBFS, sine
    // amplitude 1150 => -32.1 dBFS RMS) plus a +400 DC offset and a 20 ms -1.0 dBFS finger-tap
    // click at start (e.g. tapping the screen mic button). Under the old single-sample peak cap,
    // safe_peak_gain = 0.891 / 0.891 = 1.0 collapsed AGC to +0 dB.
    let mut pcm = pcm_tone(3_100, 1_150);
    // Add a +400 sample DC offset across the recording.
    for pair in pcm.as_chunks_mut::<2>().0 {
        let s = i16::from_le_bytes(*pair).saturating_add(400);
        *pair = s.to_le_bytes();
    }
    // Inject a 20 ms -1.0 dBFS tap click (amplitude 29_200) at 40..60 ms.
    let click = pcm_tone(20, 29_200);
    let click_offset = 40 * 32; // 40 ms at 16 kHz * 2 B
    pcm[click_offset..click_offset + click.len()].copy_from_slice(&click);

    // 1. Remote path (end-to-end DictationService -> OpenAI HTTP multipart WAV).
    let (url, accepts, server) = scripted_keep_alive_server(vec![(
        Duration::ZERO,
        r#"{"text":"Dictation works cleanly at thirty-two dBFS."}"#.to_string(),
    )]);
    let key = vault_key(OWNER, DictationProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "remote-agc-32db-click",
        url,
        Some((&key, "synthetic-openai-key")),
        true,
    );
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
    append(&service, OWNER, "coffee-32db", 0, &pcm).await;
    let DictationResult::Transcript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                upload_id: "coffee-32db".into(),
                context: None,
            },
            Some(vault),
        )
        .await
        .unwrap()
    else {
        panic!("expected final Transcript");
    };
    assert_eq!(text, "Dictation works cleanly at thirty-two dBFS.");
    assert_eq!(accepts.load(Ordering::SeqCst), 1);

    let received = server.join().unwrap();
    let body = &received[0].1;
    let wav_pos = body.windows(4).position(|w| w == b"RIFF").unwrap();
    let data_len =
        u32::from_le_bytes(body[wav_pos + 40..wav_pos + 44].try_into().unwrap()) as usize;
    let uploaded_pcm = &body[wav_pos + 44..wav_pos + 44 + data_len];

    // Measure the spoken body (after the initial 100 ms click window): must be lifted near
    // -17.5 dBFS (well above the old un-boosted -32.1 dBFS), with DC removed and zero hard clip.
    let speech_body = &uploaded_pcm[100 * 32..];
    let body_db = streaming::pcm16_rms_dbfs(speech_body);
    assert!(
        (-19.5..=-15.5).contains(&body_db),
        "expected remote AGC to lift -32.1 dBFS speech body near -17.5 dBFS despite tap click, got {body_db:.2} dBFS"
    );
    let speech_samples: Vec<i16> = speech_body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    let body_mean =
        speech_samples.iter().map(|&s| f64::from(s)).sum::<f64>() / speech_samples.len() as f64;
    assert!(
        body_mean.abs() < 25.0,
        "expected DC offset removed from speech body, got mean {body_mean:.1}"
    );
    let max_abs = uploaded_pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair).unsigned_abs())
        .max()
        .unwrap_or(0);
    assert!(
        max_abs <= 31_200,
        "expected soft limiter to keep tap transient below -0.4 dBFS without hard clipping, got {max_abs}"
    );

    // 2. Local path (`audio::normalize_speech_pcm`) must likewise lift -32.1 dBFS speech + click.
    let mut local_samples = audio::pcm16_to_f32(&pcm);
    let gain_db = audio::normalize_speech_pcm(&mut local_samples);
    assert!(
        gain_db >= 12.0,
        "expected local AGC to apply >= +12 dB gain despite tap click, got {gain_db:.2} dB"
    );
    let local_body = &local_samples[100 * 16..];
    let local_rms = (local_body
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum::<f64>()
        / local_body.len() as f64)
        .sqrt();
    let local_db = 20.0 * local_rms.log10();
    assert!(
        (-19.5..=-15.5).contains(&local_db),
        "expected local AGC speech body near -17.5 dBFS, got {local_db:.2} dBFS"
    );
    let local_peak = local_samples
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(
        local_peak <= 0.95,
        "expected local soft limiter peak <= 0.95, got {local_peak}"
    );
}

#[tokio::test]
async fn row3142_local_dictation_never_prewarms_or_streams_partials_to_openai_with_talk_key() {
    use base64::Engine as _;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = Arc::clone(&hits);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !stop_server.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            if let Ok((mut stream, _)) = listener.accept() {
                hits_server.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = std::io::Write::write_all(
                    &mut stream,
                    b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"text\":\"no\"}",
                );
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let dir = TestTempDir::new("chariox-r3142-local-no-prewarm");
    let spec = ModelSpec {
        id: "r3142-local".into(),
        file_name: "model.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 4,
    };
    std::fs::write(spec.path(dir.path()), b"tiny").unwrap();
    let engine = Arc::new(CountingLocalEngine {
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
    });
    let mut service = DictationService::with_parts(dir.path().to_path_buf(), spec, engine.clone());
    Arc::get_mut(&mut service).unwrap().services =
        remote::SpeechServices::for_test_with_prewarm(format!("http://{addr}/transcribe"));

    let vault_path = dir.path().join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "synthetic-passphrase")
        .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let vault = crate::config::UserCredentialVaultConfig {
        backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
        service: "r3142-local-no-prewarm".into(),
        path: vault_path.display().to_string(),
        ..Default::default()
    };
    let talk_key = crate::device_shared::voice_types::vault_key(
        OWNER,
        crate::device_shared::voice_types::VoiceProvider::Openai,
    )
    .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(&talk_key, "synthetic-talk-openai-key")
        .unwrap();

    // 1 s of speech followed by a 500 ms pause so local pause-committed partial decodes once.
    let mut one_sec = pcm_tone(1000, 4000);
    one_sec.extend(std::iter::repeat_n(0u8, 16_000));
    service
        .handle_with_vault(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "u1".into(),
                offset: 0,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&one_sec),
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();

    // Give any stray prewarm task a moment to dial if broken.
    tokio::time::sleep(Duration::from_millis(80)).await;

    let DictationResult::PartialTranscript { text, .. } = service
        .handle_with_vault(
            OWNER,
            DictationCommand::TranscribePartial {
                upload_id: "u1".into(),
                context: None,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap()
    else {
        panic!("expected local PartialTranscript");
    };
    assert_eq!(text, "local speech");
    assert_eq!(engine.transcribe_calls.load(Ordering::SeqCst), 1);

    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "local dictation must neither prewarm nor stream partials to OpenAI when a Talk key exists"
    );

    let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
}

#[tokio::test]
async fn row3142_load_resets_unexplicit_remote_service_to_local_and_keeps_explicit_choice() {
    let spec = || ModelSpec {
        id: "r3142-load".into(),
        file_name: "model.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 4,
    };
    let engine = || {
        Arc::new(CountingLocalEngine {
            warm_calls: AtomicUsize::new(0),
            transcribe_calls: AtomicUsize::new(0),
        })
    };

    // 1. service=openai with service_explicit=false and a ready local model resets to Local (configured=true).
    let dir_false = TestTempDir::new("chariox-r3142-load-false");
    std::fs::write(spec().path(dir_false.path()), b"tiny").unwrap();
    std::fs::write(
        dir_false.path().join("settings.json"),
        r#"{"configured":true,"service":"openai","service_explicit":false,"recognition":{}}"#,
    )
    .unwrap();
    let svc_false = DictationService::with_parts(dir_false.path().to_path_buf(), spec(), engine());
    let status_false = svc_false.status(OWNER);
    assert_eq!(status_false.service, DictationProvider::Local);
    assert!(status_false.configured);
    assert_eq!(status_false.model, DictationModelState::Ready);

    // 2. service=openai with service_explicit missing and NO local model resets to Local (configured=false,
    //    so the page offers the local model as today; never a silent way to a service).
    let dir_missing = TestTempDir::new("chariox-r3142-load-missing");
    std::fs::write(
        dir_missing.path().join("settings.json"),
        r#"{"configured":true,"service":"openai","recognition":{}}"#,
    )
    .unwrap();
    let svc_missing =
        DictationService::with_parts(dir_missing.path().to_path_buf(), spec(), engine());
    let status_missing = svc_missing.status(OWNER);
    assert_eq!(status_missing.service, DictationProvider::Local);
    assert!(!status_missing.configured);
    assert_eq!(status_missing.model, DictationModelState::NotDownloaded);

    // 3. Old unattributed mark (service=openai, service_explicit=true, NO service_origin) resets
    //    to Local on load so dictation never asks for an API key (Row 3424).
    let dir_old = TestTempDir::new("chariox-r3142-load-old-unattributed");
    std::fs::write(spec().path(dir_old.path()), b"tiny").unwrap();
    std::fs::write(
        dir_old.path().join("settings.json"),
        r#"{"configured":true,"service":"openai","service_explicit":true,"recognition":{}}"#,
    )
    .unwrap();
    let svc_old = DictationService::with_parts(dir_old.path().to_path_buf(), spec(), engine());
    let status_old = svc_old.status(OWNER);
    assert_eq!(status_old.service, DictationProvider::Local);
    assert_eq!(status_old.key_state, DictationKeyState::NotRequired);
    assert!(status_old.configured);

    // 3b. service=openai WITH an explicit service_origin stays OpenAI on load.
    let dir_true = TestTempDir::new("chariox-r3142-load-true");
    std::fs::write(
        dir_true.path().join("settings.json"),
        r#"{"configured":true,"service":"openai","service_explicit":true,"service_origin":{"by":"settings","at_ms":1700000000000},"recognition":{}}"#,
    )
    .unwrap();
    let svc_true = DictationService::with_parts(dir_true.path().to_path_buf(), spec(), engine());
    let status_true = svc_true.status(OWNER);
    assert_eq!(status_true.service, DictationProvider::Openai);
    assert!(status_true.configured);

    // 4. Choosing OpenAI via SetService persists service_explicit=true and survives restart.
    let dir_set = TestTempDir::new("chariox-r3142-load-set");
    let svc_set = DictationService::with_parts(dir_set.path().to_path_buf(), spec(), engine());
    svc_set
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: None,
            },
        )
        .await
        .unwrap();
    let svc_reloaded = DictationService::with_parts(dir_set.path().to_path_buf(), spec(), engine());
    let status_reloaded = svc_reloaded.status(OWNER);
    assert_eq!(status_reloaded.service, DictationProvider::Openai);
    assert!(status_reloaded.configured);
}

#[tokio::test]
async fn row3142_unloaded_better_model_falls_back_to_small_and_warms_in_background() {
    struct ColdBetterEngine {
        loaded: std::sync::atomic::AtomicBool,
        warm_calls: AtomicUsize,
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for ColdBetterEngine {
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn warm(&self, _model: &Path) -> Result<(), String> {
            self.warm_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(Transcription {
                text: "heard by better".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct FastSmallEngine;
    impl SpeechEngine for FastSmallEngine {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "heard by small".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3142-cold-fallback");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    let better_engine = Arc::new(ColdBetterEngine {
        loaded: std::sync::atomic::AtomicBool::new(false),
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        Arc::new(FastSmallEngine),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    // Better is ready & chosen, but NOT loaded yet -> press 1 must use small immediately and
    // kick off background warm-load so press 2 uses better.
    let first = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(
        first.text, "heard by small",
        "press with unloaded better model must use small model immediately"
    );
    for _ in 0..100 {
        if better_engine.is_loaded() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        better_engine.is_loaded(),
        "press with unloaded better model must start loading better in background"
    );
    let second = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(
        second.text, "heard by better",
        "next press after background load finishes must use better model"
    );
}

#[tokio::test]
async fn row3424_unattributed_remote_settings_json_goes_local_without_asking_for_key() {
    struct SmokeBetterEngine;
    impl SpeechEngine for SmokeBetterEngine {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "ok".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3424-unattributed-settings");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    // Unattributed phone settings.json (small_model=true, service="openai", service_explicit=true,
    // no small_model_explicit, no service_origin).
    std::fs::write(
        dir.path().join("settings.json"),
        r#"{"configured":true,"service":"openai","service_explicit":true,"recognition":{"owner":{"languages":["en","es"],"auto_detect":true}},"small_model":true}"#,
    )
    .unwrap();
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        Arc::new(CountingLocalEngine {
            warm_calls: AtomicUsize::new(0),
            transcribe_calls: AtomicUsize::new(0),
        }),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            Arc::new(SmokeBetterEngine),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    // Immediately routes to Local with no API key required (small model works until better is on).
    let before = service.status("owner");
    assert_eq!(before.service, DictationProvider::Local);
    assert_eq!(before.key_state, DictationKeyState::NotRequired);
    // Once better writes once on this device, better becomes active as well.
    service.let_better_work();
    let status = service.status("owner");
    assert_eq!(status.service, DictationProvider::Local);
    assert_eq!(status.key_state, DictationKeyState::NotRequired);
    assert!(
        status.better.as_ref().unwrap().in_use,
        "better model must be active after writing once"
    );
}

#[tokio::test]
async fn row3142_press_during_loading_uses_small_and_memory_short_never_loads_better() {
    struct BlockingWarmBetter {
        loaded: std::sync::atomic::AtomicBool,
        warm_calls: AtomicUsize,
        entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release_rx: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl SpeechEngine for BlockingWarmBetter {
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn warm(&self, _model: &Path) -> Result<(), String> {
            self.warm_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_rx.lock().unwrap().take() {
                let _ = rx.recv();
            }
            self.loaded.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "heard by better".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct FastSmall;
    impl SpeechEngine for FastSmall {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "heard by small".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {}
    }

    // 1. Memory floor check: >= 1.5 GB must remain after 1.14 GB Parakeet load.
    assert!(!crate::speech_rest::can_preload_better_with(Some(
        crate::speech_rest::PHONE_KEEP_FREE_BYTES + crate::speech_rest::PARAKEET_MEMORY_BYTES - 1
    )));
    assert!(crate::speech_rest::can_preload_better_with(Some(
        crate::speech_rest::PHONE_KEEP_FREE_BYTES + crate::speech_rest::PARAKEET_MEMORY_BYTES
    )));

    let dir = TestTempDir::new("chariox-r3142-during-load");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let better_engine = Arc::new(BlockingWarmBetter {
        loaded: std::sync::atomic::AtomicBool::new(false),
        warm_calls: AtomicUsize::new(0),
        entered_tx: std::sync::Mutex::new(Some(entered_tx)),
        release_rx: std::sync::Mutex::new(Some(release_rx)),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec.clone(),
        Arc::new(FastSmall),
        Some(crate::dictation::models::Better::with_parts(
            better_spec.clone(),
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );

    // Memory short -> press uses small silently and NEVER starts warming better.
    service.set_memory_allows_preload(Arc::new(|| false));
    let short_res = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(short_res.text, "heard by small");
    assert_eq!(better_engine.warm_calls.load(Ordering::SeqCst), 0);

    // Memory OK -> press 1 uses small and kicks off background warm; press 2 DURING loading also
    // uses small immediately without waiting; after load finishes, press 3 uses better.
    service.set_memory_allows_preload(Arc::new(|| true));
    let p1 = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(p1.text, "heard by small");
    entered_rx.await.unwrap();

    let p2 = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(
        p2.text, "heard by small",
        "press during loading must use small immediately without waiting"
    );
    assert_eq!(
        better_engine.warm_calls.load(Ordering::SeqCst),
        1,
        "press during loading must not stack a duplicate warm-load"
    );

    let _ = release_tx.send(());
    for _ in 0..100 {
        if better_engine.is_loaded() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let p3 = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            vec![0.5; 16_000],
            RecognitionLanguages::Auto,
        )
        .await
        .unwrap();
    assert_eq!(p3.text, "heard by better");
}

#[tokio::test]
async fn row3142_auto_arrival_respects_small_model_explicit_smoke_gate_and_service_origin() {
    struct ToggleSmokeEngine {
        fail: std::sync::atomic::AtomicBool,
    }
    impl SpeechEngine for ToggleSmokeEngine {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            if self.fail.load(Ordering::SeqCst) {
                return Err("smoke check failed".into());
            }
            Ok(Transcription {
                text: "ok".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3142-origin-smoke");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    let smoke_engine = Arc::new(ToggleSmokeEngine {
        fail: std::sync::atomic::AtomicBool::new(true),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec.clone(),
        Arc::new(CountingLocalEngine {
            warm_calls: AtomicUsize::new(0),
            transcribe_calls: AtomicUsize::new(0),
        }),
        Some(crate::dictation::models::Better::with_parts(
            better_spec.clone(),
            smoke_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    // 1. Failing smoke write keeps small model in use.
    service.keep_choice(true).unwrap();
    service.let_better_work();
    assert!(!service.status(OWNER).better.unwrap().in_use);

    // 2. Explicit OpenAI choice WITH origin survives let_better_work AND restart.
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: Some(crate::local::DictationServiceOrigin {
                    by: crate::local::DictationServiceOriginKind::Settings,
                    at_ms: 1_700_000_000_000,
                }),
            },
        )
        .await
        .unwrap();
    smoke_engine.fail.store(false, Ordering::SeqCst);
    service.let_better_work();
    let st = service.status(OWNER);
    assert_eq!(st.service, DictationProvider::Openai);
    assert_eq!(
        st.service_origin.as_ref().map(|o| o.by),
        Some(crate::local::DictationServiceOriginKind::Settings)
    );
    assert!(
        st.better.unwrap().in_use,
        "better local model becomes active for double-press/calls without changing explicit OpenAI dictation"
    );

    // 3. Explicit UseBetterModel { on: false } sets small_model_explicit and blocks auto-switch.
    service
        .handle(OWNER, DictationCommand::UseBetterModel { on: false })
        .await
        .unwrap();
    service.let_better_work();
    assert!(!service.status(OWNER).better.unwrap().in_use);
    // Reload from disk: both explicit OpenAI origin and explicit small_model survive restart.
    let reloaded = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        Arc::new(CountingLocalEngine {
            warm_calls: AtomicUsize::new(0),
            transcribe_calls: AtomicUsize::new(0),
        }),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            smoke_engine,
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    let rst = reloaded.status(OWNER);
    assert_eq!(rst.service, DictationProvider::Openai);
    assert_eq!(
        rst.service_origin.as_ref().map(|o| o.by),
        Some(crate::local::DictationServiceOriginKind::Settings)
    );
    assert!(!rst.better.unwrap().in_use);
}

#[tokio::test(start_paused = true)]
async fn row3205_chosen_better_model_stays_loaded_across_30_min_rest_and_reloads_after_pressure() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct TrackedBetter {
        loaded: AtomicBool,
        warm_calls: AtomicUsize,
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for TrackedBetter {
        fn warm(&self, _model: &Path) -> Result<(), String> {
            self.warm_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(Transcription {
                text: "heard by better".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct SmallFallback {
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for SmallFallback {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Transcription {
                text: "heard by small".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3205-rest-retention");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();

    let small_engine = Arc::new(SmallFallback {
        transcribe_calls: AtomicUsize::new(0),
    });
    let better_engine = Arc::new(TrackedBetter {
        loaded: AtomicBool::new(false),
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        small_engine.clone(),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    service.set_memory_allows_preload(Arc::new(|| true));

    // Kept across unlocked/locked rest unless memory/heat/battery pressure sets AtOnce.
    let under_pressure = Arc::new(AtomicBool::new(false));
    let pressure_flag = Arc::clone(&under_pressure);
    service.rest().follow(move || {
        if pressure_flag.load(Ordering::SeqCst) {
            crate::speech_rest::Rest::AtOnce
        } else {
            crate::speech_rest::Rest::Kept
        }
    });

    // Startup warm loads better model before any press.
    assert!(service.warm_better_in_background());
    for _ in 0..200 {
        if service.better_is_loaded() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        tokio::task::yield_now().await;
    }
    assert!(service.better_is_loaded());

    // After 35 minutes of idle rest, better model is STILL loaded (no 5-min unload).
    tokio::time::sleep(std::time::Duration::from_secs(35 * 60)).await;
    tokio::task::yield_now().await;
    assert!(
        service.better_is_loaded(),
        "chosen better model must remain loaded after 35 minutes of rest"
    );

    // First press after 35 min rest uses warm better model directly (zero small fallback).
    let pcm = vec![0.1_f32; 1600];
    let out = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            pcm.clone(),
            RecognitionLanguages::of(None),
        )
        .await
        .expect("press after 35 min rest");
    assert_eq!(out.text, "heard by better");
    assert_eq!(small_engine.transcribe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 1);

    // Memory pressure (Rest::AtOnce) unloads after 10 s quiet.
    under_pressure.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    tokio::task::yield_now().await;
    assert!(
        !service.better_is_loaded(),
        "memory pressure (Rest::AtOnce) must unload the better model cleanly"
    );

    // Pressure clears -> background re-warm reloads BEFORE the next press.
    under_pressure.store(false, Ordering::SeqCst);
    assert!(service.warm_better_in_background());
    for _ in 0..200 {
        if service.better_is_loaded() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        tokio::task::yield_now().await;
    }
    assert!(service.better_is_loaded());
    let out2 = service
        .recognize_caller(
            &tokio::runtime::Handle::current(),
            pcm,
            RecognitionLanguages::of(None),
        )
        .await
        .expect("press after pressure cleared and re-warmed");
    assert_eq!(out2.text, "heard by better");
    assert_eq!(small_engine.transcribe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn row3142_review_p2_cold_or_low_ram_partial_and_prewarm_and_transfer_and_smoke_gates() {
    use base64::Engine as _;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CountingBetter {
        loaded: AtomicBool,
        warm_calls: AtomicUsize,
        transcribe_calls: AtomicUsize,
        release_calls: AtomicUsize,
        fail_transcribe: AtomicBool,
    }
    impl SpeechEngine for CountingBetter {
        fn warm(&self, _model: &Path) -> Result<(), String> {
            self.warm_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_transcribe.load(Ordering::SeqCst) {
                return Err("smoke failed".into());
            }
            self.loaded.store(true, Ordering::SeqCst);
            Ok(Transcription {
                text: "better words".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {
            self.release_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct CountingSmall {
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for CountingSmall {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Transcription {
                text: "small words".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3142-review-p2");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();

    let small_engine = Arc::new(CountingSmall {
        transcribe_calls: AtomicUsize::new(0),
    });
    let better_engine = Arc::new(CountingBetter {
        loaded: AtomicBool::new(false),
        warm_calls: AtomicUsize::new(0),
        transcribe_calls: AtomicUsize::new(0),
        release_calls: AtomicUsize::new(0),
        fail_transcribe: AtomicBool::new(false),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        small_engine.clone(),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );

    // P2 #5: let_better_work gates on memory_allows_preload() before smoke transcribe.
    service.set_memory_allows_preload(Arc::new(|| false));
    service.let_better_work();
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 0);

    // P2 #3: with memory_allows_preload=false, AppendAudio (prewarm), partial, and Stop all use
    // small model and never warm or transcribe on better.
    let pcm: Vec<u8> = (0..16_000)
        .flat_map(|i| {
            let sample = if i % 40 < 20 { 6000i16 } else { -6000i16 };
            sample.to_le_bytes()
        })
        .collect();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "u1".into(),
                offset: 0,
                pcm_base64: b64.clone(),
            },
        )
        .await
        .unwrap();
    let _ = service
        .handle(
            OWNER,
            DictationCommand::TranscribePartial {
                upload_id: "u1".into(),
                context: None,
            },
        )
        .await
        .unwrap();
    let res = service.transcribe(OWNER, "u1", None).await.unwrap();
    assert!(matches!(res, DictationResult::Transcript { text, .. } if text == "small words"));
    assert_eq!(better_engine.warm_calls.load(Ordering::SeqCst), 0);
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 0);
    assert!(small_engine.transcribe_calls.load(Ordering::SeqCst) >= 1);

    // P2 #4: zero-timestamp Transfer normalizes to Local and never triggers dictation_service_changed.
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
                origin: Some(crate::local::DictationServiceOrigin {
                    by: crate::local::DictationServiceOriginKind::Transfer,
                    at_ms: 0,
                }),
            },
        )
        .await
        .unwrap();
    assert_eq!(service.selected_service(), DictationProvider::Local);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "u2".into(),
                offset: 0,
                pcm_base64: b64,
            },
        )
        .await
        .unwrap();
    let res2 = service.transcribe(OWNER, "u2", None).await.unwrap();
    assert!(matches!(res2, DictationResult::Transcript { text, .. } if text == "small words"));

    // P2 #5: failed smoke check calls release() on the better engine and stops retries.
    service.set_memory_allows_preload(Arc::new(|| true));
    better_engine.fail_transcribe.store(true, Ordering::SeqCst);
    service.let_better_work();
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 1);
    assert!(better_engine.release_calls.load(Ordering::SeqCst) >= 1);
    assert!(
        !service.better_needs_takeover(),
        "failed smoke test must prevent repeated takeover retries"
    );
}

#[tokio::test]
async fn row3142_review_p2_slow_small_skips_partial_and_transient_pressure_retries_takeover() {
    use base64::Engine as _;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FastBetter {
        loaded: AtomicBool,
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for FastBetter {
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn supports_fast_partials(&self) -> bool {
            true
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(Transcription {
                text: "better".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct SlowSmall {
        transcribe_calls: AtomicUsize,
    }
    impl SpeechEngine for SlowSmall {
        fn supports_fast_partials(&self) -> bool {
            false
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Transcription {
                text: "small".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3142-review-p2-slow-small");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    std::fs::write(
        dir.path().join("settings.json"),
        br#"{"service":"local","small_model":true}"#,
    )
    .unwrap();

    let small_engine = Arc::new(SlowSmall {
        transcribe_calls: AtomicUsize::new(0),
    });
    let better_engine = Arc::new(FastBetter {
        loaded: AtomicBool::new(false),
        transcribe_calls: AtomicUsize::new(0),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        small_engine.clone(),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );

    // Transient low-memory skip keeps better_needs_takeover() == true so the loop retries later.
    service.set_memory_allows_preload(Arc::new(|| false));
    assert!(service.better_needs_takeover());
    service.let_better_work();
    assert!(!service.better_is_chosen());
    assert!(
        service.better_needs_takeover(),
        "transient memory skip must keep takeover pending for loop retry"
    );

    // Pressure clears -> retry succeeds and activates better.
    service.set_memory_allows_preload(Arc::new(|| true));
    service.let_better_work();
    assert!(service.better_is_chosen());
    assert!(!service.better_needs_takeover());

    // Unload better + drop memory below floor -> upload falls back to SlowSmall, whose
    // supports_fast_partials() is false, so TranscribePartial must return unsupported without
    // running SlowSmall or FastBetter.
    better_engine.release();
    service.set_memory_allows_preload(Arc::new(|| false));
    let pcm: Vec<u8> = (0..16_000)
        .flat_map(|i| {
            let sample = if i % 40 < 20 { 6000i16 } else { -6000i16 };
            sample.to_le_bytes()
        })
        .collect();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&pcm);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "slow-small-u1".into(),
                offset: 0,
                pcm_base64: b64,
            },
        )
        .await
        .unwrap();
    let partial_err = service
        .handle(
            OWNER,
            DictationCommand::TranscribePartial {
                upload_id: "slow-small-u1".into(),
                context: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        partial_err
            .to_string()
            .contains("dictation_partial_unsupported")
            || partial_err.to_string().contains("too slow"),
        "expected dictation_partial_unsupported, got {partial_err}"
    );
    assert_eq!(small_engine.transcribe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn row3142_unwritable_settings_fails_once_without_second_load_until_settings_saved() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CountingBetter {
        loaded: AtomicBool,
        transcribe_calls: AtomicUsize,
        release_calls: AtomicUsize,
    }
    impl SpeechEngine for CountingBetter {
        fn is_loaded(&self) -> bool {
            self.loaded.load(Ordering::SeqCst)
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            self.transcribe_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(true, Ordering::SeqCst);
            Ok(Transcription {
                text: "better".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {
            self.release_calls.fetch_add(1, Ordering::SeqCst);
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    struct DummySmall;
    impl SpeechEngine for DummySmall {
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            languages: &RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "small".into(),
                language: languages.label(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("chariox-r3142-unwritable-settings");
    let small_spec = ModelSpec {
        id: "small.bin".into(),
        file_name: "small.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 5,
    };
    let better_spec = ModelSpec {
        id: "better.bin".into(),
        file_name: "better.bin".into(),
        url: String::new(),
        sha256: String::new(),
        size_bytes: 6,
    };
    std::fs::write(small_spec.path(dir.path()), b"small").unwrap();
    std::fs::write(better_spec.path(dir.path()), b"better").unwrap();
    // Place a non-empty directory at settings.json so atomic save_settings fails even as root.
    let settings_dir = dir.path().join("settings.json");
    std::fs::create_dir_all(&settings_dir).unwrap();
    std::fs::write(settings_dir.join("blocker"), b"x").unwrap();

    let better_engine = Arc::new(CountingBetter {
        loaded: AtomicBool::new(false),
        transcribe_calls: AtomicUsize::new(0),
        release_calls: AtomicUsize::new(0),
    });
    let service = DictationService::with_models(
        dir.path().to_path_buf(),
        small_spec,
        Arc::new(DummySmall),
        Some(crate::dictation::models::Better::with_parts(
            better_spec,
            better_engine.clone(),
            dir.path().join("lib"),
            Vec::new(),
        )),
    );
    // Start on small_model=true (unattributed) so takeover is needed.
    service.set_memory_allows_preload(Arc::new(|| true));
    {
        let mut inner = service.lock();
        inner.settings.small_model = true;
    }
    service
        .better
        .as_ref()
        .unwrap()
        .unwanted
        .store(true, Ordering::SeqCst);

    assert!(service.better_needs_takeover());
    service.let_better_work();
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 1);
    assert!(better_engine.release_calls.load(Ordering::SeqCst) >= 1);
    assert!(!service.better_is_chosen());
    assert!(
        !service.better_needs_takeover(),
        "failed save_settings must disable repeated takeover retries"
    );

    // Subsequent loop rounds must never reload the better model.
    for _ in 0..5 {
        if service.better_needs_takeover() {
            service.let_better_work();
        }
    }
    assert_eq!(
        better_engine.transcribe_calls.load(Ordering::SeqCst),
        1,
        "unwritable settings must never trigger a second load"
    );

    // Once the settings path becomes writable and settings change cleanly, takeover can retry.
    std::fs::remove_dir_all(&settings_dir).unwrap();
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Local,
                origin: None,
            },
        )
        .await
        .unwrap();
    assert!(service.better_needs_takeover());
    service.let_better_work();
    assert!(service.better_is_chosen());
    assert_eq!(better_engine.transcribe_calls.load(Ordering::SeqCst), 2);
}
