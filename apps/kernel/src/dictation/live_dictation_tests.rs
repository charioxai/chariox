//! Row 1397 live dictation tests: remote OpenAI/ElevenLabs streaming partials over pooled
//! keep-alive HTTP with LocalAgreement-2 stabilization, shared Voice Vault key lookup,
//! non-blocking single-flight concurrency, and non-blanking silence handling.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
async fn remote_transcribe_partial_uses_shared_voice_vault_key_and_isolates_owners() {
    let (url, accepts, server) = scripted_keep_alive_server(vec![
        (Duration::ZERO, r#"{"text":"hola mundo"}"#.into()),
        (Duration::ZERO, r#"{"text":"hola mundo final"}"#.into()),
    ]);
    let shared_voice_key =
        crate::voice::vault_key(OWNER, crate::voice::VoiceProvider::Openai).unwrap();
    let (_dir, service, vault) = live_remote_service(
        "shared-voice-key",
        url,
        Some((&shared_voice_key, "synthetic-voice-openai-key")),
        true,
    );
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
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
        panic!("expected PartialTranscript using shared Voice Vault key");
    };
    assert_eq!(text, "hola mundo");

    // Final Stop must resolve the same shared Voice Vault key end-to-end instead of failing with dictation_no_key.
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
        panic!("expected final Transcript using shared Voice Vault key");
    };
    assert_eq!(text, "hola mundo final");

    // Different user must not borrow OWNER's shared Voice Vault key for either partials or final Stop.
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
