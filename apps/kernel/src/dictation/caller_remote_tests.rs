// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2432 (B1): caller / locked-phone speech uses the owner's configured speech service within a
//! short timeout, falling back to the on-device model on a locked Vault, offline/no-net, refusal,
//! quota exhaustion, or timeout.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::catalog::ModelSpec;
use super::engine::SpeechEngine;
use super::languages::RecognitionLanguages;
use super::*;
use crate::calls::{CallTranscriber, LocalCallTranscriber};
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::local::{DictationCommand, DictationProvider};
use crate::test_support::TestTempDir;

const TEST_OWNER: &str = "caller-remote-owner";
const FAKE_MODEL_BYTES: &[u8] = b"row2432 fake local dictation model bytes for unit tests";

struct CountingLocalEngine {
    calls: AtomicUsize,
    last_samples: Mutex<Vec<f32>>,
    reply: String,
}

impl CountingLocalEngine {
    fn new(reply: &str) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            last_samples: Mutex::new(Vec::new()),
            reply: reply.to_owned(),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl SpeechEngine for CountingLocalEngine {
    fn transcribe(
        &self,
        model: &Path,
        samples: &[f32],
        languages: &RecognitionLanguages,
    ) -> Result<Transcription, String> {
        assert!(model.exists(), "local fallback requires installed model");
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_samples.lock().unwrap() = samples.to_vec();
        Ok(Transcription {
            text: self.reply.clone(),
            language: languages.forced().unwrap_or("en").to_owned(),
        })
    }

    fn release(&self) {}
}

/// 1 s of 16 kHz mono s16le voiced audio well above `trim_remote_pcm`'s active speech floor.
fn voiced_pcm_16khz() -> Vec<u8> {
    let samples = 16_000usize;
    let mut pcm = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let sample: i16 = if (i / 16) % 2 == 0 { 6_000 } else { -6_000 };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    pcm
}

fn spawn_http_stt(
    status: u16,
    body: &'static str,
    delay: Duration,
) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let task = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        };
        let _ = stream.set_nonblocking(false);
        hits_bg.fetch_add(1, Ordering::SeqCst);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).is_err() {
                return;
            }
            head.push(byte[0]);
        }
        let content_length = String::from_utf8_lossy(&head)
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        let mut payload = vec![0u8; content_length];
        let _ = stream.read_exact(&mut payload);
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    (url, hits, task)
}

fn make_service(
    name: &str,
    url: String,
    caller_timeout: Duration,
    local_reply: &str,
) -> (
    TestTempDir,
    Arc<DictationService>,
    Arc<CountingLocalEngine>,
    UserCredentialVaultConfig,
) {
    let temp = TestTempDir::new(name);
    let dict_dir = temp.path().join("dictation");
    std::fs::create_dir_all(&dict_dir).unwrap();
    std::fs::write(dict_dir.join("model.bin"), FAKE_MODEL_BYTES).unwrap();
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("dictation-r2432-{name}"),
        path: temp.path().join("vault.json").display().to_string(),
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
            &vault_key(TEST_OWNER, DictationProvider::Openai).unwrap(),
            "synthetic-openai-key",
        )
        .unwrap();

    let engine = Arc::new(CountingLocalEngine::new(local_reply));
    let spec = ModelSpec {
        id: "test-local".into(),
        file_name: "model.bin".into(),
        url: "http://127.0.0.1:1/unused".into(),
        sha256: tests::sha256_hex(FAKE_MODEL_BYTES),
        size_bytes: FAKE_MODEL_BYTES.len() as u64,
    };
    let mut service = DictationService::with_parts(dict_dir, spec, engine.clone());
    {
        let inner = Arc::get_mut(&mut service).unwrap();
        inner.services = remote::SpeechServices::for_test_with_caller_timeout(url, caller_timeout);
        inner.vault = Some(vault.clone());
    }
    (temp, service, engine, vault)
}

#[tokio::test]
async fn row2432_caller_uses_chosen_remote_service_without_running_local_engine() {
    let (url, hits, server) =
        spawn_http_stt(200, r#"{"text":"What color is the sky?"}"#, Duration::ZERO);
    let (_temp, service, local, vault) =
        make_service("remote-ok", url, Duration::from_secs(3), "local fallback");
    service
        .handle_with_vault(
            TEST_OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();

    let transcriber = LocalCallTranscriber::for_phone_call(service.clone(), TEST_OWNER);
    assert!(transcriber.leaves_phone());
    let text = transcriber
        .transcribe_16khz_pcm(&voiced_pcm_16khz())
        .await
        .unwrap();

    assert_eq!(text, "What color is the sky?");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "remote service must be contacted"
    );
    assert_eq!(
        local.call_count(),
        0,
        "local Whisper must not run when remote succeeds"
    );
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
}

#[tokio::test]
async fn row2432_caller_falls_back_to_local_on_refusal_quota_timeout_and_offline() {
    let pcm = voiced_pcm_16khz();

    // 1. Refused API key (HTTP 401)
    let (url, hits, server) = spawn_http_stt(
        401,
        r#"{"error":{"code":"invalid_api_key"}}"#,
        Duration::ZERO,
    );
    let (_t1, s1, local1, v1) = make_service(
        "refusal",
        url,
        Duration::from_secs(3),
        "local after refusal",
    );
    s1.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v1.clone()),
    )
    .await
    .unwrap();
    let got = LocalCallTranscriber::for_phone_call(s1, TEST_OWNER)
        .transcribe_16khz_pcm(&pcm)
        .await
        .unwrap();
    assert_eq!(got, "local after refusal");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "refusal test must contact remote service"
    );
    assert_eq!(local1.call_count(), 1);
    assert!(
        !local1.last_samples.lock().unwrap().is_empty(),
        "same recorded audio must reach local fallback"
    );
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v1.path).unwrap();

    // 2. No credit / quota (HTTP 429)
    let (url, hits, server) = spawn_http_stt(
        429,
        r#"{"error":{"code":"insufficient_quota"}}"#,
        Duration::ZERO,
    );
    let (_t2, s2, local2, v2) =
        make_service("quota", url, Duration::from_secs(3), "local after quota");
    s2.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v2.clone()),
    )
    .await
    .unwrap();
    let got = LocalCallTranscriber::for_phone_call(s2, TEST_OWNER)
        .transcribe_16khz_pcm(&pcm)
        .await
        .unwrap();
    assert_eq!(got, "local after quota");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "quota test must contact remote service"
    );
    assert_eq!(local2.call_count(), 1);
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v2.path).unwrap();

    // 3. Timeout exceeding short caller budget (150 ms budget, 600 ms server delay)
    let (url, hits, server) =
        spawn_http_stt(200, r#"{"text":"too late"}"#, Duration::from_millis(600));
    let (_t3, s3, local3, v3) = make_service(
        "timeout",
        url,
        Duration::from_millis(150),
        "local after timeout",
    );
    s3.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v3.clone()),
    )
    .await
    .unwrap();
    let started = Instant::now();
    let got = LocalCallTranscriber::for_phone_call(s3, TEST_OWNER)
        .transcribe_16khz_pcm(&pcm)
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(got, "local after timeout");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(local3.call_count(), 1);
    assert!(
        elapsed < Duration::from_millis(550),
        "caller timeout must fall back before slow server finishes ({elapsed:?})"
    );
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v3.path).unwrap();

    // 4. Offline / unreachable port
    let closed_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_t4, s4, local4, v4) = make_service(
        "offline",
        format!("http://127.0.0.1:{closed_port}/transcribe"),
        Duration::from_secs(3),
        "local after offline",
    );
    s4.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v4.clone()),
    )
    .await
    .unwrap();
    let got = LocalCallTranscriber::for_phone_call(s4, TEST_OWNER)
        .transcribe_16khz_pcm(&pcm)
        .await
        .unwrap();
    assert_eq!(got, "local after offline");
    assert_eq!(local4.call_count(), 1);
    crate::secret::lock_chariox_encrypted_vault(&v4.path).unwrap();
}

#[tokio::test]
async fn row2432_locked_vault_falls_back_to_local_at_once_without_network() {
    // Bind a listener that would record any connection if the locked-Vault path tried HTTP.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());

    let (_temp, service, local, vault) = make_service(
        "locked-vault",
        url,
        Duration::from_secs(3),
        "local while vault shut",
    );
    service
        .handle_with_vault(
            TEST_OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();
    // Shut the Vault (as on a locked phone whose Vault is locked).
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();

    let started = Instant::now();
    let got = LocalCallTranscriber::for_phone_call(service, TEST_OWNER)
        .transcribe_16khz_pcm(&voiced_pcm_16khz())
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(got, "local while vault shut");
    assert_eq!(local.call_count(), 1);
    assert!(
        elapsed < Duration::from_millis(250),
        "shut Vault must fall back at once ({elapsed:?})"
    );
    assert!(
        listener.accept().is_err(),
        "no sound may be sent over the network when the Vault is shut"
    );
}

#[tokio::test]
async fn row2432_implicit_openai_snapshots_provider_and_stays_consistent_with_voice_check() {
    // 1. Default config (service == Local, service_explicit == false) with an unlocked OpenAI key
    // auto-selects OpenAI at session construction and disables early_decode.
    let (url, hits, server) =
        spawn_http_stt(200, r#"{"text":"Implicit remote works."}"#, Duration::ZERO);
    let (_t1, s1, local1, v1) = make_service(
        "implicit-open",
        url,
        Duration::from_secs(3),
        "local fallback",
    );
    assert_eq!(s1.vault_lookup_count(), 0);
    let transcriber = LocalCallTranscriber::for_phone_call(s1.clone(), TEST_OWNER);
    assert_eq!(
        s1.vault_lookup_count(),
        1,
        "provider resolution must read the Vault once at session construction"
    );
    assert!(transcriber.leaves_phone());
    assert!(!transcriber.early_decode());
    let text = transcriber
        .transcribe_16khz_pcm(&voiced_pcm_16khz())
        .await
        .unwrap();
    assert_eq!(text, "Implicit remote works.");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(local1.call_count(), 0);
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v1.path).unwrap();

    // 2. If the Vault was locked when for_phone_call ran (service_explicit == false), the session
    // snapshots Local; unlocking the Vault mid-utterance must NOT switch to remote behind
    // press_to_talk's check_voice_first snapshot.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let (_t2, s2, local2, v2) = make_service(
        "implicit-locked",
        url,
        Duration::from_secs(3),
        "stayed local",
    );
    crate::secret::lock_chariox_encrypted_vault(&v2.path).unwrap();

    let transcriber = LocalCallTranscriber::for_phone_call(s2, TEST_OWNER);
    assert!(!transcriber.leaves_phone());

    // Unlock the Vault after construction (simulating another client unlocking mid-utterance).
    crate::secret::unlock_chariox_encrypted_vault(
        &v2.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let text = transcriber
        .transcribe_16khz_pcm(&voiced_pcm_16khz())
        .await
        .unwrap();
    assert_eq!(text, "stayed local");
    assert_eq!(local2.call_count(), 1);
    assert!(
        listener.accept().is_err(),
        "snapshotted Local session must not send audio remotely after mid-utterance Vault unlock"
    );
    crate::secret::lock_chariox_encrypted_vault(&v2.path).unwrap();
}

#[tokio::test]
async fn row2432_100_audio_frames_perform_zero_vault_reads() {
    let (_temp, service, _local, vault) = make_service(
        "zero-vault-frames",
        "http://127.0.0.1:9".to_owned(),
        Duration::from_secs(3),
        "local",
    );
    // Implicit config (service == Local, service_explicit == false): previously every
    // early_decode() / leaves_phone() call re-read and decrypted the Vault.
    let transcriber: Arc<dyn CallTranscriber> = Arc::new(LocalCallTranscriber::for_phone_call(
        service.clone(),
        TEST_OWNER,
    ));
    let after_init = service.vault_lookup_count();
    assert_eq!(
        after_init, 1,
        "expected exactly 1 Vault lookup at construction"
    );

    // Direct per-frame calls on the 20 ms audio loop perform 0 Vault reads.
    for _ in 0..100 {
        let _ = transcriber.early_decode();
        let _ = transcriber.leaves_phone();
    }
    assert_eq!(
        service.vault_lookup_count() - after_init,
        0,
        "100 audio frames must perform 0 Vault reads"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row2432_100_voiced_pcm_frames_through_press_to_talk_perform_zero_vault_reads() {
    let (url, hits, server) =
        spawn_http_stt(200, r#"{"text":"Zero vault reads."}"#, Duration::ZERO);
    let (_temp, service, _local, vault) = make_service(
        "zero-vault-frames-ptt",
        url,
        Duration::from_secs(3),
        "local",
    );
    let transcriber: Arc<dyn CallTranscriber> = Arc::new(LocalCallTranscriber::for_phone_call(
        service.clone(),
        TEST_OWNER,
    ));
    let after_init = service.vault_lookup_count();
    assert_eq!(
        after_init, 1,
        "expected exactly 1 Vault lookup at construction"
    );

    // Feeding 100 real voiced 20 ms PCM frames (2 s) through press_to_talk::listen reaches
    // the per-frame early_decode() check on every voiced frame with 0 Vault lookups.
    let mut pcm = voiced_pcm_16khz();
    pcm.extend_from_slice(&voiced_pcm_16khz());
    assert_eq!(
        pcm.len(),
        100 * crate::dictation::streaming::VAD_FRAME_BYTES
    );
    let result =
        crate::voice::press_to_talk::listen(std::io::Cursor::new(pcm), transcriber, None, |_| {})
            .await;
    assert_eq!(result.words, "Zero vault reads.");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        service.vault_lookup_count() - after_init,
        0,
        "100 voiced PCM frames through press_to_talk::listen must perform 0 Vault lookups"
    );
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
}

fn voiced_pcm_seconds(seconds: usize) -> Vec<u8> {
    let one = voiced_pcm_16khz();
    let mut out = Vec::with_capacity(one.len() * seconds);
    for _ in 0..seconds {
        out.extend_from_slice(&one);
    }
    out
}

fn spawn_http_stt_many(
    responses: Vec<(u16, &'static str, Duration)>,
) -> (String, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let task = std::thread::spawn(move || {
        for (status, body, delay) in responses {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            };
            let _ = stream.set_nonblocking(false);
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    return;
                }
                head.push(byte[0]);
            }
            let content_length = String::from_utf8_lossy(&head)
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            let mut payload = vec![0u8; content_length];
            let _ = stream.read_exact(&mut payload);
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, hits, task)
}

#[tokio::test]
async fn row2432_regular_multi_chunk_dictation_keeps_per_chunk_timeout() {
    // 25 s voiced recording splits into 2 chunks (> 20 s max chunk). Each chunk takes 300 ms
    // (< 500 ms per-chunk final_timeout), while total time ~600 ms exceeds 500 ms. Regular
    // prompt-bar dictation must still succeed with both chunks.
    let (url, hits, server) = spawn_http_stt_many(vec![
        (200, r#"{"text":"first piece"}"#, Duration::from_millis(300)),
        (
            200,
            r#"{"text":"second piece"}"#,
            Duration::from_millis(300),
        ),
    ]);
    let services =
        remote::SpeechServices::for_test_with_final_timeout(url, Duration::from_millis(500));
    let pcm_25s = voiced_pcm_seconds(25);
    let started = Instant::now();
    let text = services
        .transcribe(
            DictationProvider::Openai,
            "synthetic-openai-key",
            &pcm_25s,
            &RecognitionLanguages::Auto,
        )
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(text, "first piece second piece");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert!(
        elapsed >= Duration::from_millis(550),
        "total elapsed across two chunks should exceed single per-chunk limit ({elapsed:?})"
    );
    server.join().unwrap();
}

#[tokio::test]
async fn row2432_caller_multi_chunk_utterance_falls_back_after_total_budget() {
    // 25 s voiced caller utterance splits into 2 chunks. Total caller budget is 600 ms:
    // chunk 1 takes 250 ms (leaving ~350 ms), chunk 2 takes 800 ms (> remaining ~350 ms).
    // Caller STT must time out with dictation_network within the single total budget and fall
    // back to the local model on the same recorded audio.
    let pcm_25s = voiced_pcm_seconds(25);

    // 1. Direct transcribe_caller returns Some("dictation_network") when total budget expires.
    let (url_err, hits_err, server_err) = spawn_http_stt_many(vec![
        (200, r#"{"text":"first piece"}"#, Duration::from_millis(250)),
        (200, r#"{"text":"too slow"}"#, Duration::from_millis(800)),
    ]);
    let services_err =
        remote::SpeechServices::for_test_with_caller_timeout(url_err, Duration::from_millis(600));
    let err = services_err
        .transcribe_caller(
            DictationProvider::Openai,
            "synthetic-openai-key",
            &pcm_25s,
            &RecognitionLanguages::Auto,
        )
        .unwrap_err();
    assert_eq!(
        error_code_of(&err),
        Some("dictation_network"),
        "expired caller budget must use dictation_network"
    );
    assert!(hits_err.load(Ordering::SeqCst) >= 1);
    server_err.join().unwrap();

    // 2. End-to-end LocalCallTranscriber falls back to local on the same audio within the total budget.
    let (url, hits, server) = spawn_http_stt_many(vec![
        (200, r#"{"text":"first piece"}"#, Duration::from_millis(250)),
        (200, r#"{"text":"too slow"}"#, Duration::from_millis(800)),
    ]);
    let (_temp, service, local, vault) = make_service(
        "caller-multi-chunk",
        url,
        Duration::from_millis(600),
        "local multi-chunk fallback",
    );
    service
        .handle_with_vault(
            TEST_OWNER,
            DictationCommand::SetService {
                service: DictationProvider::Openai,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();
    let started = Instant::now();
    let got = LocalCallTranscriber::for_phone_call(service, TEST_OWNER)
        .transcribe_16khz_pcm(&pcm_25s)
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(got, "local multi-chunk fallback");
    assert!(hits.load(Ordering::SeqCst) >= 1);
    assert_eq!(local.call_count(), 1);
    assert!(
        elapsed < Duration::from_millis(820),
        "two-chunk caller utterance must abort within total 600 ms budget, not wait per chunk ({elapsed:?})"
    );
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
}

#[test]
fn row2432_phone_whisper_uses_single_pass_for_multilang_and_multi_span() {
    // Construct a 7.8 s voiced clip with two clear 300 ms silence pauses (3 speech spans),
    // matching the dp-en-readonly.wav shape that previously triggered 3 LID passes + 1 full decode
    // (~53 s) on phone small cores.
    let mut samples = Vec::new();
    let voiced_chunk = |len_samples: usize| -> Vec<f32> {
        (0..len_samples)
            .map(|i| if (i / 16) % 2 == 0 { 0.25 } else { -0.25 })
            .collect()
    };
    samples.extend(voiced_chunk(16_000 * 2 + 4_000)); // 2.25 s
    samples.resize(samples.len() + 16_000 * 3 / 10, 0.0); // 300 ms pause
    samples.extend(voiced_chunk(16_000 * 2 + 4_000)); // 2.25 s
    samples.resize(samples.len() + 16_000 * 3 / 10, 0.0); // 300 ms pause
    samples.extend(voiced_chunk(16_000 * 2 + 4_000)); // 2.25 s

    let spans = audio::split_pause_segments(&samples);
    assert!(
        spans.len() >= 3,
        "test fixture must split into >=3 pause-separated spans, got {}",
        spans.len()
    );

    let bilingual = RecognitionLanguages::Only(vec!["en".into(), "es".into()]);
    // Desktop (few_cores = false) never splits pauses into per-span LID passes (row 2446);
    // it runs one whole-recording candidate-LID pass instead.
    assert_eq!(
        engine::whisper_pass_strategy(&bilingual, false),
        engine::WhisperPassStrategy::DetectAmongCandidates
    );
    // Auto is always a single pass on both desktop and phone.
    assert_eq!(
        engine::whisper_pass_strategy(&RecognitionLanguages::Auto, false),
        engine::WhisperPassStrategy::SinglePass(None)
    );
    // Phone small cores (few_cores = true) MUST run one single Whisper pass (not 4 passes = 53 s).
    assert_eq!(
        engine::whisper_pass_strategy(&bilingual, true),
        engine::WhisperPassStrategy::SinglePass(None)
    );
    assert_eq!(
        engine::whisper_pass_strategy(&RecognitionLanguages::Auto, true),
        engine::WhisperPassStrategy::SinglePass(None)
    );
    assert_eq!(
        engine::whisper_pass_strategy(&RecognitionLanguages::Only(vec!["es".into()]), true),
        engine::WhisperPassStrategy::SinglePass(Some("es".into()))
    );

    // Even on a single continuous span with 2+ languages, phone avoids the extra most_likely pass.
    assert_eq!(
        engine::whisper_pass_strategy(&bilingual, false),
        engine::WhisperPassStrategy::DetectAmongCandidates
    );
    assert_eq!(
        engine::whisper_pass_strategy(&bilingual, true),
        engine::WhisperPassStrategy::SinglePass(None)
    );
}

#[tokio::test]
async fn row2432_caller_records_remote_network_failure_only_on_network_fallback() {
    let pcm = voiced_pcm_16khz();

    // 1. Remote 200 OK -> remote_network_failed == false
    let (url, hits, server) = spawn_http_stt(200, r#"{"text":"Online ok."}"#, Duration::ZERO);
    let (_t1, s1, _l1, v1) = make_service("netflag-ok", url, Duration::from_secs(3), "local");
    s1.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v1.clone()),
    )
    .await
    .unwrap();
    let tr1 = LocalCallTranscriber::for_phone_call(s1, TEST_OWNER);
    assert_eq!(tr1.transcribe_16khz_pcm(&pcm).await.unwrap(), "Online ok.");
    assert!(!tr1.remote_network_failed());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v1.path).unwrap();

    // 2. HTTP 429 quota -> falls back to local, but internet IS reachable so remote_network_failed == false
    let (url, hits, server) = spawn_http_stt(
        429,
        r#"{"error":{"code":"insufficient_quota"}}"#,
        Duration::ZERO,
    );
    let (_t2, s2, _l2, v2) =
        make_service("netflag-quota", url, Duration::from_secs(3), "local quota");
    s2.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v2.clone()),
    )
    .await
    .unwrap();
    let tr2 = LocalCallTranscriber::for_phone_call(s2, TEST_OWNER);
    assert_eq!(tr2.transcribe_16khz_pcm(&pcm).await.unwrap(), "local quota");
    assert!(
        !tr2.remote_network_failed(),
        "HTTP 429 quota error must not mark the phone offline"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&v2.path).unwrap();

    // 3. Unreachable port (no net) -> falls back to local AND sets remote_network_failed == true
    let closed_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_t3, s3, _l3, v3) = make_service(
        "netflag-offline",
        format!("http://127.0.0.1:{closed_port}/transcribe"),
        Duration::from_secs(3),
        "local offline",
    );
    s3.handle_with_vault(
        TEST_OWNER,
        DictationCommand::SetService {
            service: DictationProvider::Openai,
        },
        Some(v3.clone()),
    )
    .await
    .unwrap();
    let tr3 = LocalCallTranscriber::for_phone_call(s3, TEST_OWNER);
    assert_eq!(
        tr3.transcribe_16khz_pcm(&pcm).await.unwrap(),
        "local offline"
    );
    assert!(
        tr3.remote_network_failed(),
        "network fallback must record remote_network_failed so locked press-to-talk speaks offline notice"
    );
    crate::secret::lock_chariox_encrypted_vault(&v3.path).unwrap();
}
