//! Row 1360 dictation latency tests: HTTP keep-alive connection reuse, silence trimming,
//! pure-silence fast-path, credential-free prewarm, and background local model preload.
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

const OWNER: &str = "user-latency";

struct UnusedLocalEngine;

impl SpeechEngine for UnusedLocalEngine {
    fn transcribe(
        &self,
        _model: &Path,
        _samples: &[f32],
        _languages: &languages::RecognitionLanguages,
    ) -> Result<Transcription, String> {
        Err("local engine should not run in remote test".into())
    }
    fn release(&self) {}
}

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

type RecordedRequests = Vec<(String, Vec<u8>)>;
type KeepAliveServer = (
    String,
    Arc<AtomicUsize>,
    std::thread::JoinHandle<RecordedRequests>,
);

fn keep_alive_server(expected_requests: usize, body: &'static str) -> KeepAliveServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_thread = accepts.clone();
    let handle = std::thread::spawn(move || {
        let mut received = Vec::new();
        while received.len() < expected_requests {
            let (mut stream, _) = listener.accept().unwrap();
            accepts_thread.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            while received.len() < expected_requests {
                let Some((head, req_body)) = read_http_request(&mut stream) else {
                    break;
                };
                let is_head = head.starts_with("HEAD ");
                received.push((head, req_body));
                if is_head {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n"
                    );
                } else {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                        body.len()
                    );
                }
                let _ = stream.flush();
            }
        }
        received
    });
    (url, accepts, handle)
}

fn remote_test_service(
    name: &str,
    url: String,
) -> (
    TestTempDir,
    Arc<DictationService>,
    UserCredentialVaultConfig,
) {
    let dir = TestTempDir::new(&format!("dictation-latency-{name}"));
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
        service: format!("dictation-latency-{name}"),
        path: dir.path().join("vault.json").display().to_string(),
        ..Default::default()
    };
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
        .unwrap()
        .set_vault_secret(
            &vault_key(OWNER, DictationProvider::Openai).unwrap(),
            "synthetic-latency-key",
        )
        .unwrap();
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

async fn upload_and_transcribe(
    service: &Arc<DictationService>,
    vault: &UserCredentialVaultConfig,
    upload_id: &str,
    pcm: &[u8],
) -> DictationResult {
    use base64::Engine as _;
    let chunk_size = 128 * 1024;
    let mut offset = 0usize;
    while offset < pcm.len() {
        let end = (offset + chunk_size).min(pcm.len());
        service
            .handle(
                OWNER,
                DictationCommand::AppendAudio {
                    upload_id: upload_id.into(),
                    offset: offset as u64,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode(&pcm[offset..end]),
                },
            )
            .await
            .unwrap();
        offset = end;
    }
    service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                context: None,
                upload_id: upload_id.into(),
            },
            Some(vault.clone()),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn remote_speech_reuses_pooled_keep_alive_connection_across_transcriptions() {
    let (url, accepts, server) = keep_alive_server(2, r#"{"text":"hello keep-alive"}"#);
    let (_dir, service, vault) = remote_test_service("keepalive", url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    let clip = pcm_tone(1000, 4000);
    for idx in 0..2 {
        let reply = upload_and_transcribe(&service, &vault, &format!("ka-{idx}"), &clip).await;
        assert!(
            matches!(reply, DictationResult::Transcript { ref text, .. } if text == "hello keep-alive")
        );
    }

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "SpeechServices must reuse a pooled keep-alive connection instead of opening a fresh TCP/TLS connection per transcription"
    );
}

#[tokio::test]
async fn remote_speech_trims_leading_and_trailing_silence_while_preserving_speech_padding() {
    let (url, _accepts, server) = keep_alive_server(1, r#"{"text":"trimmed speech"}"#);
    let (_dir, service, vault) = remote_test_service("trim-silence", url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    // 3.0 s ambient noise (-60 dBFS) + 3.0 s speech (-20 dBFS) + 4.0 s ambient noise = 10.0 s (320,000 B).
    let mut pcm = Vec::with_capacity(320_000);
    pcm.extend_from_slice(&pcm_tone(3000, 32));
    pcm.extend_from_slice(&pcm_tone(3000, 4600));
    pcm.extend_from_slice(&pcm_tone(4000, 32));

    let reply = upload_and_transcribe(&service, &vault, "trim-1", &pcm).await;
    assert!(
        matches!(reply, DictationResult::Transcript { ref text, .. } if text == "trimmed speech")
    );

    let requests = server.join().unwrap();
    let body = &requests[0].1;
    let wav_pos = body.windows(4).position(|w| w == b"RIFF").unwrap();
    let data_len =
        u32::from_le_bytes(body[wav_pos + 40..wav_pos + 44].try_into().unwrap()) as usize;
    assert!(
        data_len < 160_000,
        "expected leading/trailing silence trimmed below 160 KB (5 s), got {data_len} bytes"
    );
    assert!(
        data_len >= 108_000,
        "expected full 3 s speech plus safety padding preserved (>= 108 KB), got {data_len} bytes"
    );
    let wav_pcm = &body[wav_pos + 44..wav_pos + 44 + data_len];
    let peak = wav_pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b).unsigned_abs())
        .max()
        .unwrap_or(0);
    assert!(
        peak >= 4000,
        "speech content must be preserved intact (peak={peak})"
    );
}

#[tokio::test]
async fn remote_speech_short_circuits_pure_silence_without_http_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let (_dir, service, vault) = remote_test_service("pure-silence", url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    // 2.0 s of quiet room floor (-56 dBFS): must return empty transcript locally with 0 HTTP hits.
    let quiet = pcm_tone(2000, 50);
    let started = Instant::now();
    let reply = upload_and_transcribe(&service, &vault, "quiet-1", &quiet).await;
    let elapsed = started.elapsed();

    assert!(matches!(reply, DictationResult::Transcript { ref text, .. } if text.is_empty()));
    assert!(
        listener.accept().is_err(),
        "pure silence should short-circuit locally without making a remote HTTP request"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "pure silence fast-path should complete locally, took {elapsed:?}"
    );
}

#[tokio::test]
async fn remote_speech_prewarm_populates_keep_alive_pool_without_credentials() {
    let (url, accepts, server) = keep_alive_server(2, r#"{"text":"prewarmed"}"#);
    let (_dir, mut service, vault) = remote_test_service("prewarm", url.clone());
    Arc::get_mut(&mut service).unwrap().services =
        remote::SpeechServices::for_test_with_prewarm(url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    // First AppendAudio(offset = 0) triggers background credential-free HEAD prewarm while speaking.
    use base64::Engine as _;
    let clip = pcm_tone(1000, 4000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "pw-1".into(),
                offset: 0,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&clip),
            },
        )
        .await
        .unwrap();

    // Wait briefly for background HEAD prewarm to populate ureq's keep-alive pool.
    let wait_start = Instant::now();
    while accepts.load(Ordering::SeqCst) == 0 && wait_start.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "offset == 0 AppendAudio should trigger background prewarm"
    );
    // Give the keep-alive HEAD response a moment to return the socket to the pool.
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Subsequent Transcribe reuses the exact pre-warmed socket!
    let reply = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                context: None,
                upload_id: "pw-1".into(),
            },
            Some(vault),
        )
        .await
        .unwrap();
    assert!(matches!(reply, DictationResult::Transcript { ref text, .. } if text == "prewarmed"));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].0.starts_with("HEAD "),
        "first request must be credential-free HEAD prewarm, got: {}",
        requests[0].0
    );
    let head_lower = requests[0].0.to_ascii_lowercase();
    assert!(
        !head_lower.contains("authorization:") && !head_lower.contains("xi-api-key:"),
        "prewarm HEAD must never send credentials"
    );
    assert!(
        requests[0].1.is_empty(),
        "prewarm HEAD must send empty body"
    );
    assert!(requests[1].0.starts_with("POST "));
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "POST transcribe must reuse the pre-warmed keep-alive TCP connection"
    );
}

#[tokio::test]
async fn local_append_audio_offset_zero_prewarms_model_asynchronously() {
    struct WarmTrackingEngine {
        warm_calls: Arc<AtomicUsize>,
        warm_delay: Duration,
    }
    impl SpeechEngine for WarmTrackingEngine {
        fn warm(&self, model: &Path) -> Result<(), String> {
            assert!(model.exists(), "warm only runs when model file exists");
            std::thread::sleep(self.warm_delay);
            self.warm_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn transcribe(
            &self,
            _model: &Path,
            _samples: &[f32],
            _languages: &languages::RecognitionLanguages,
        ) -> Result<Transcription, String> {
            Ok(Transcription {
                text: "ok".into(),
                language: "en".into(),
            })
        }
        fn release(&self) {}
    }

    let dir = TestTempDir::new("dictation-latency-local-warm");
    let model_bytes = b"stub local whisper model bytes";
    std::fs::write(dir.path().join("model.bin"), model_bytes).unwrap();
    let warm_calls = Arc::new(AtomicUsize::new(0));
    let service = DictationService::with_parts(
        dir.path().to_path_buf(),
        ModelSpec {
            id: "test-local".into(),
            file_name: "model.bin".into(),
            url: "http://127.0.0.1:1/unused".into(),
            sha256: "0".repeat(64),
            size_bytes: model_bytes.len() as u64,
        },
        Arc::new(WarmTrackingEngine {
            warm_calls: warm_calls.clone(),
            warm_delay: Duration::from_millis(60),
        }),
    );

    use base64::Engine as _;
    let chunk = base64::engine::general_purpose::STANDARD.encode(pcm_tone(200, 3000));
    let start = Instant::now();
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "local-1".into(),
                offset: 0,
                pcm_base64: chunk.clone(),
            },
        )
        .await
        .unwrap();
    // AppendAudio must return immediately without blocking on the 60 ms model load.
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "AppendAudio must not block on model warm-up"
    );

    // Second chunk (offset > 0) must NOT trigger another warm call.
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "local-1".into(),
                offset: (DICTATION_SAMPLE_RATE_HZ as u64 * 2 * 200) / 1000,
                pcm_base64: chunk,
            },
        )
        .await
        .unwrap();

    let wait_start = Instant::now();
    while warm_calls.load(Ordering::SeqCst) == 0 && wait_start.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        warm_calls.load(Ordering::SeqCst),
        1,
        "offset == 0 should trigger exactly one background local model warm"
    );
}

#[test]
fn trim_remote_pcm_handles_boundaries_quiet_speech_and_existing_fixtures() {
    // Empty -> None
    assert!(remote::trim_remote_pcm(&[]).is_none());

    // Existing remote_tests.rs fixture (0x0101 = 257, -42.1 dBFS) -> 100% untrimmed!
    let fixture = vec![1u8; MIN_SPEECH_BYTES];
    assert_eq!(remote::trim_remote_pcm(&fixture), Some(fixture.as_slice()));

    // Quiet speech (-38 dBFS, amplitude ~580) -> preserved, never dropped!
    let quiet_speech = pcm_tone(1000, 580);
    assert_eq!(
        remote::trim_remote_pcm(&quiet_speech),
        Some(quiet_speech.as_slice())
    );

    // Sub-threshold room noise (-47.7 dBFS RMS, peak -44.7 dBFS) is rejected locally to prevent
    // remote hallucination on quiet ambient mic noise.
    let room_noise = pcm_tone(1000, 190);
    assert!(remote::trim_remote_pcm(&room_noise).is_none());

    // Pure ambient floor (-56 dBFS, amplitude 50) -> None (fast-path skip).
    let silence = pcm_tone(1000, 50);
    assert!(remote::trim_remote_pcm(&silence).is_none());
}

#[tokio::test]
async fn remote_speech_retries_once_on_fresh_connection_after_reset_pooled_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_thread = accepts.clone();
    let server = std::thread::spawn(move || {
        // Connection 1: respond with keep-alive, then immediately close/drop the idle socket so
        // the next POST hits a closed/reset pooled socket in ureq's ConnectionPool.
        let (mut s1, _) = listener.accept().unwrap();
        accepts_thread.fetch_add(1, Ordering::SeqCst);
        s1.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = read_http_request(&mut s1).unwrap();
        let body1 = r#"{"text":"first ok"}"#;
        write!(
            s1,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body1}",
            body1.len()
        )
        .unwrap();
        s1.flush().unwrap();
        // Keep s1 open until the second POST pulls it from ureq's pool and begins writing,
        // then abruptly drop s1 mid-request so send_bytes deterministically hits Transport error.
        let mut first_byte = [0u8; 1];
        let _ = s1.read(&mut first_byte);
        drop(s1);

        // Connection 2: serves the retried stateless POST on a fresh socket.
        let (mut s2, _) = listener.accept().unwrap();
        accepts_thread.fetch_add(1, Ordering::SeqCst);
        s2.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = read_http_request(&mut s2).unwrap();
        let body2 = r#"{"text":"recovered on fresh socket"}"#;
        write!(
            s2,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body2}",
            body2.len()
        )
        .unwrap();
        s2.flush().unwrap();
    });

    let (_dir, service, vault) = remote_test_service("reset-retry", url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    let clip = pcm_tone(1000, 4000);
    let r1 = upload_and_transcribe(&service, &vault, "reset-1", &clip).await;
    assert!(matches!(r1, DictationResult::Transcript { ref text, .. } if text == "first ok"));
    // Let the server FIN/RST reach the kernel TCP stack before the second POST.
    tokio::time::sleep(Duration::from_millis(40)).await;

    let r2 = upload_and_transcribe(&service, &vault, "reset-2", &clip).await;
    assert!(
        matches!(r2, DictationResult::Transcript { ref text, .. } if text == "recovered on fresh socket"),
        "expected transparent one-shot retry on fresh socket, got {r2:?}"
    );
    server.join().unwrap();
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn remote_speech_discards_stale_pooled_socket_past_idle_ttl() {
    let (url, accepts, server) = keep_alive_server(2, r#"{"text":"fresh after ttl"}"#);
    let (_dir, mut service, vault) = remote_test_service("idle-ttl", url.clone());
    Arc::get_mut(&mut service).unwrap().services =
        remote::SpeechServices::for_test_with_idle_ttl(url, Duration::from_millis(30));
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    let clip = pcm_tone(1000, 4000);
    let r1 = upload_and_transcribe(&service, &vault, "ttl-1", &clip).await;
    assert!(
        matches!(r1, DictationResult::Transcript { ref text, .. } if text == "fresh after ttl")
    );
    assert_eq!(accepts.load(Ordering::SeqCst), 1);

    // Wait past the explicit idle TTL: checkout_agent must discard the stale pool and open a fresh socket.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let r2 = upload_and_transcribe(&service, &vault, "ttl-2", &clip).await;
    assert!(
        matches!(r2, DictationResult::Transcript { ref text, .. } if text == "fresh after ttl")
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        2,
        "stale pooled socket past idle TTL must be discarded and replaced with a fresh connection"
    );
}

#[test]
fn default_remote_service_never_prewarms_in_unit_tests() {
    let services = remote::SpeechServices::default();
    assert!(
        !services.claim_prewarm(DictationProvider::Openai),
        "default SpeechServices must not dial live https://api.openai.com under #[cfg(test)]"
    );
    assert!(
        !services.claim_prewarm(DictationProvider::Elevenlabs),
        "default SpeechServices must not dial live https://api.elevenlabs.io under #[cfg(test)]"
    );
}

#[tokio::test]
async fn remote_speech_records_pool_activity_after_http_error_and_retries_reset_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_thread = accepts.clone();
    let server = std::thread::spawn(move || {
        // Connection 1: return a drained keep-alive HTTP 500 error so ureq returns the socket to
        // its pool, then drop the socket as soon as the second POST begins writing to it.
        let (mut s1, _) = listener.accept().unwrap();
        accepts_thread.fetch_add(1, Ordering::SeqCst);
        s1.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = read_http_request(&mut s1).unwrap();
        let body1 = r#"{"error":{"code":"server_error"}}"#;
        write!(
            s1,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body1}",
            body1.len()
        )
        .unwrap();
        s1.flush().unwrap();
        let mut first_byte = [0u8; 1];
        let _ = s1.read(&mut first_byte);
        drop(s1);

        // Connection 2: serves the retried stateless POST on a fresh socket.
        let (mut s2, _) = listener.accept().unwrap();
        accepts_thread.fetch_add(1, Ordering::SeqCst);
        s2.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = read_http_request(&mut s2).unwrap();
        let body2 = r#"{"text":"recovered after status error"}"#;
        write!(
            s2,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body2}",
            body2.len()
        )
        .unwrap();
        s2.flush().unwrap();
    });

    let (_dir, service, vault) = remote_test_service("status-retry", url);
    service
        .handle(
            OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
        )
        .await
        .unwrap();

    use base64::Engine as _;
    let clip = pcm_tone(1000, 4000);
    service
        .handle(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: "status-1".into(),
                offset: 0,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&clip),
            },
        )
        .await
        .unwrap();
    let err = service
        .handle_with_vault(
            OWNER,
            DictationCommand::Transcribe {
                context: None,
                upload_id: "status-1".into(),
            },
            Some(vault.clone()),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DaemonError::RelayTransport { ref code, .. } if code == "dictation_network"),
        "expected dictation_network error on HTTP 500, got {err:?}"
    );

    let r2 = upload_and_transcribe(&service, &vault, "status-2", &clip).await;
    assert!(
        matches!(r2, DictationResult::Transcript { ref text, .. } if text == "recovered after status error"),
        "expected one-shot retry after HTTP error pooled socket reset, got {r2:?}"
    );
    server.join().unwrap();
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
}

#[test]
fn row_2447_trim_keeps_500ms_lead_and_linear_gain_raises_once_without_clipping() {
    // 1. Leading/trailing trim margin must keep 500 ms (25 x 20 ms frames = 16,000 B) on each side
    //    so tight first-word boundaries never clip consonants or trip Parakeet/remote models.
    let lead_silence = vec![0u8; 32_000]; // 1.0 s
    let speech = pcm_tone(1_000, 1_500); // 1.0 s active tone
    let trail_silence = vec![0u8; 32_000]; // 1.0 s
    let mut padded = Vec::with_capacity(lead_silence.len() + speech.len() + trail_silence.len());
    padded.extend_from_slice(&lead_silence);
    padded.extend_from_slice(&speech);
    padded.extend_from_slice(&trail_silence);
    let trimmed = remote::trim_remote_pcm(&padded).expect("speech must pass trim gate");
    assert_eq!(
        trimmed.len(),
        speech.len() + 2 * 16_000,
        "expected 500 ms leading and 500 ms trailing padding around 1 s speech, got {} B",
        trimmed.len()
    );

    // 2. Quiet room-like utterance with sharp crest factor (speech body at -37.7 dBFS + brief peak
    //    at -15 dBFS): one fixed linear gain capped at +12 dB and peak <= -3.0 dBFS, ZERO soft-clipping.
    let mut crest = pcm_tone(1_000, 600); // body amplitude 600 (~ -37.7 dBFS RMS)
    let peak_burst = pcm_tone(40, 5_800); // peak amplitude 5800 (~ -15.0 dBFS)
    crest[6_400..6_400 + peak_burst.len()].copy_from_slice(&peak_burst);
    let normalized = remote::normalize_remote_pcm(&crest);
    let max_in = crest
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| i16::from_le_bytes(*p).unsigned_abs())
        .max()
        .unwrap() as f64;
    let max_out = normalized
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| i16::from_le_bytes(*p).unsigned_abs())
        .max()
        .unwrap() as f64;
    let peak_gain_db = 20.0 * (max_out / max_in).log10();
    let body_in_rms = f64::from(streaming::pcm16_rms_dbfs(&crest[16_000..]));
    let body_out_rms = f64::from(streaming::pcm16_rms_dbfs(&normalized[16_000..]));
    let body_gain_db = body_out_rms - body_in_rms;
    assert!(
        max_out / 32768.0 <= 0.715,
        "peak must stay at or below -3 dBFS (0.708), got {:.3}",
        max_out / 32768.0
    );
    assert!(
        peak_gain_db <= 12.1 && body_gain_db <= 12.1,
        "fixed gain must never exceed +12 dB (peak_gain={peak_gain_db:.2} dB, body_gain={body_gain_db:.2} dB)"
    );
    assert!(
        (body_gain_db - peak_gain_db).abs() < 0.35,
        "gain must be strictly linear with no soft-clipping (body={body_gain_db:.2} dB vs peak={peak_gain_db:.2} dB)"
    );

    // 3. Clean near voice already peaking above -3 dBFS must pass through untouched (never clipped).
    let loud = pcm_tone(500, 26_000); // peak ~ -2.0 dBFS
    assert_eq!(
        remote::normalize_remote_pcm(&loud).as_ref(),
        loud.as_slice()
    );

    // 4. Local path (`audio::normalize_speech_pcm`) obeys the exact same no-clip +12 dB linear rule.
    let mut local = audio::pcm16_to_f32(&crest);
    let local_gain_db = audio::normalize_speech_pcm(&mut local);
    let local_peak = local.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(
        local_gain_db > 11.5 && local_gain_db <= 12.1,
        "expected ~+12 dB linear local gain, got {local_gain_db:.2} dB"
    );
    assert!(
        local_peak <= 0.715,
        "local peak must stay at or below -3 dBFS, got {local_peak:.3}"
    );
    let mut local_loud = audio::pcm16_to_f32(&loud);
    assert_eq!(audio::normalize_speech_pcm(&mut local_loud), 0.0);
}
