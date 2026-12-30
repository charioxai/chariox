// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-10 / MP-11: the real service entry point, Vault lookup and HTTP adapter.
use super::*;
use crate::app::DaemonAppLifecycleExt as _;
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::error::DaemonError;
use crate::local::DictationCommand;
use crate::local::DictationKeyState;
use crate::local::DictationProvider;
use crate::local::DictationResult;
use crate::local::DictationStatus;
use crate::local::DICTATION_SAMPLE_RATE_HZ;
use std::time::Duration;

fn fake_service(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let task = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let size = String::from_utf8_lossy(&head)
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|value| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes).unwrap();
        write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        head.extend(bytes);
        head
    });
    (url, task)
}

fn service(name: &str, url: String) -> (PathBuf, Arc<DictationService>, UserCredentialVaultConfig) {
    let dir = scratch(name);
    let mut service = DictationService::with_parts(
        dir.clone(),
        spec_for("unused".into(), MODEL_BYTES),
        Arc::new(ScriptedEngine {
            heard: Mutex::default(),
            choices: Mutex::default(),
            text: "must not use whisper".into(),
            fail: true,
            released: AtomicUsize::new(0),
        }),
    );
    Arc::get_mut(&mut service).unwrap().services = remote::SpeechServices::for_test(url);
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("dictation-r4-{name}"),
        path: dir.join("vault.json").display().to_string(),
        ..Default::default()
    };
    std::fs::create_dir_all(&dir).unwrap();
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
    (dir, service, vault)
}

async fn choose(service: &Arc<DictationService>, provider: DictationProvider) {
    service
        .handle(OWNER, DictationCommand::SetService { service: provider })
        .await
        .unwrap();
}

async fn speech(service: &Arc<DictationService>, owner: &str) {
    use base64::Engine as _;
    service
        .handle(
            owner,
            DictationCommand::AppendAudio {
                upload_id: "speech".into(),
                offset: 0,
                pcm_base64: base64::engine::general_purpose::STANDARD
                    .encode(vec![1u8; MIN_SPEECH_BYTES]),
            },
        )
        .await
        .unwrap();
}

async fn transcribe(
    service: &Arc<DictationService>,
    owner: &str,
    vault: &UserCredentialVaultConfig,
) -> Result<DictationResult, DaemonError> {
    service
        .handle_with_vault(
            owner,
            DictationCommand::Transcribe {
                context: None,
                upload_id: "speech".into(),
            },
            Some(vault.clone()),
        )
        .await
}

fn store(vault: &UserCredentialVaultConfig, owner: &str, provider: DictationProvider, value: &str) {
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .unwrap()
        .set_vault_secret(&vault_key(owner, provider).unwrap(), value)
        .unwrap();
}

#[tokio::test]
async fn row_2446_remote_unselected_sends_no_language_field_to_openai_or_elevenlabs() {
    for provider in [DictationProvider::Openai, DictationProvider::Elevenlabs] {
        let (url, request) = fake_service(
            200,
            r#"{"text":"hola desde el teléfono","language_code":"es"}"#,
        );
        let (dir, service, vault) = service(&format!("remote-unselected-{provider:?}"), url);
        choose(&service, provider).await;
        // Deliberately do NOT call SetLanguages: unselected default must let remote detect.
        store(&vault, OWNER, provider, "synthetic-speech-key");
        speech(&service, OWNER).await;
        assert!(
            matches!(transcribe(&service, OWNER, &vault).await.unwrap(), DictationResult::Transcript { text, .. } if text == "hola desde el teléfono")
        );
        let bytes = request.join().unwrap();
        let request = String::from_utf8_lossy(&bytes);
        assert!(
            !request.contains("name=\"language\"\r\n"),
            "OpenAI must not receive a forced language field when nothing is chosen: {request}"
        );
        assert!(
            !request.contains("name=\"language_code\"\r\n"),
            "ElevenLabs must not receive a forced language_code when nothing is chosen: {request}"
        );
        assert!(
            !request.contains("name=\"prompt\"\r\n"),
            "unselected auto-detect must not send a single-language prompt: {request}"
        );
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn remote_speech_uses_documented_requests_and_needs_no_local_model() {
    for provider in [DictationProvider::Openai, DictationProvider::Elevenlabs] {
        let (url, request) =
            fake_service(200, r#"{"text":"hello from speech","language_code":"en"}"#);
        let (dir, service, vault) = service(&format!("remote-{provider:?}"), url);
        choose(&service, provider).await;
        service
            .handle(
                OWNER,
                DictationCommand::SetLanguages {
                    languages: vec!["es".into()],
                    auto_detect: false,
                },
            )
            .await
            .unwrap();
        store(&vault, OWNER, provider, "synthetic-speech-key");
        speech(&service, OWNER).await;
        assert!(
            matches!(transcribe(&service, OWNER, &vault).await.unwrap(), DictationResult::Transcript { text, .. } if text == "hello from speech")
        );
        let bytes = request.join().unwrap();
        let request = String::from_utf8_lossy(&bytes);
        assert!(request.contains("Content-Type: multipart/form-data;"));
        assert!(request.contains("filename=\"dictation.wav\""));
        assert!(request.contains("Content-Type: audio/wav"));
        let wav = bytes.windows(4).position(|part| part == b"RIFF").unwrap();
        assert_eq!(&bytes[wav + 8..wav + 12], b"WAVE");
        assert_eq!(&bytes[wav + 24..wav + 28], &16_000u32.to_le_bytes());
        assert_eq!(
            &bytes[wav + 44..wav + 44 + MIN_SPEECH_BYTES],
            vec![1u8; MIN_SPEECH_BYTES]
        );
        if provider == DictationProvider::Openai {
            assert!(request.contains("Authorization: Bearer synthetic-speech-key\r\n"));
            assert!(request.contains("name=\"model\"\r\n\r\ngpt-transcribe\r\n"));
            assert!(request.contains("name=\"language\"\r\n\r\nes\r\n"));
        } else {
            assert!(request.contains("xi-api-key: synthetic-speech-key\r\n"));
            assert!(request.contains("name=\"model_id\"\r\n\r\nscribe_v2\r\n"));
            assert!(request.contains("name=\"language_code\"\r\n\r\nes\r\n"));
            assert!(request.contains("name=\"tag_audio_events\"\r\n\r\nfalse\r\n"));
        }
        let saved = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(!saved.contains("synthetic-speech-key"));
        let status = serde_json::to_string(&service.status(OWNER)).unwrap();
        assert!(!status.contains("synthetic-speech-key"));
        let restarted = DictationService::new(dir.clone());
        assert_eq!(restarted.status(OWNER).service, provider);
        assert_ne!(
            restarted.status(OWNER).vault_key,
            restarted.status("other-user").vault_key
        );
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn remote_speech_errors_are_typed_and_never_echo_provider_bodies() {
    for provider in [DictationProvider::Openai, DictationProvider::Elevenlabs] {
        for (status, body, expected) in [
            (
                401,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "dictation_bad_key",
            ),
            (
                403,
                r#"{"detail":{"status":"invalid_api_key","message":"synthetic-secret-echo"}}"#,
                "dictation_bad_key",
            ),
            (
                429,
                r#"{"error":{"message":"synthetic-secret-echo"}}"#,
                "dictation_quota",
            ),
            (
                401,
                r#"{"detail":{"status":"quota_exceeded","message":"synthetic-secret-echo"}}"#,
                "dictation_quota",
            ),
            (503, "synthetic-secret-echo", "dictation_network"),
            (
                200,
                "synthetic-secret-echo",
                "dictation_transcription_failed",
            ),
            (
                400,
                "synthetic-secret-echo",
                "dictation_transcription_failed",
            ),
        ] {
            let (url, request) = fake_service(status, body);
            let (dir, service, vault) =
                service(&format!("errors-{provider:?}-{status}-{expected}"), url);
            choose(&service, provider).await;
            store(&vault, OWNER, provider, "synthetic-secret-echo");
            speech(&service, OWNER).await;
            let error = transcribe(&service, OWNER, &vault).await.unwrap_err();
            assert!(
                matches!(&error, DaemonError::RelayTransport { code, .. } if code == expected),
                "{error}"
            );
            assert!(!format!("{error:?}").contains("synthetic-secret-echo"));
            request.join().unwrap();
            crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[tokio::test]
async fn remote_speech_reads_only_its_owners_current_vault_entry() {
    for provider in [DictationProvider::Openai, DictationProvider::Elevenlabs] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        drop(listener);
        let (dir, service, vault) = service(&format!("key-{provider:?}"), url);
        choose(&service, provider).await;
        store(&vault, "other-user", provider, "synthetic-other-user-key");
        speech(&service, OWNER).await;
        assert!(
            matches!(transcribe(&service, OWNER, &vault).await.unwrap_err(), DaemonError::RelayTransport { code, .. } if code == "dictation_no_key")
        );
        store(&vault, OWNER, provider, "synthetic-first-key");
        speech(&service, OWNER).await;
        assert!(
            matches!(transcribe(&service, OWNER, &vault).await.unwrap_err(), DaemonError::RelayTransport { code, .. } if code == "dictation_network")
        );
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
            .unwrap()
            .delete_vault_secret(&vault_key(OWNER, provider).unwrap())
            .unwrap();
        speech(&service, OWNER).await;
        assert!(
            matches!(transcribe(&service, OWNER, &vault).await.unwrap_err(), DaemonError::RelayTransport { code, .. } if code == "dictation_no_key")
        );
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn dictation_key_status_is_owner_scoped_metadata_and_tracks_vault_lock() {
    let (dir, service, vault) = service("key-status", "http://127.0.0.1:1/unused".into());
    choose(&service, DictationProvider::Openai).await;
    async fn status(
        service: &Arc<DictationService>,
        owner: &str,
        vault: &UserCredentialVaultConfig,
    ) -> DictationStatus {
        let DictationResult::Status { status } = service
            .handle_with_vault(owner, DictationCommand::Status, Some(vault.clone()))
            .await
            .unwrap()
        else {
            panic!("status")
        };
        status
    }
    assert_eq!(
        status(&service, OWNER, &vault).await.key_state,
        DictationKeyState::Missing
    );
    store(
        &vault,
        OWNER,
        DictationProvider::Openai,
        "synthetic-speech-key",
    );
    let saved = status(&service, OWNER, &vault).await;
    assert_eq!(saved.key_state, DictationKeyState::Saved);
    assert!(!serde_json::to_string(&saved)
        .unwrap()
        .contains("synthetic-speech-key"));
    assert_eq!(
        status(&service, "other-user", &vault).await.key_state,
        DictationKeyState::Missing
    );
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    assert_eq!(
        status(&service, OWNER, &vault).await.key_state,
        DictationKeyState::Locked
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Start with a disposable CHARIOX_HOME and the normal kernel host/port variables.
/// One fake HTTP 401 is served for a normal Web mic/Stop recording. No production
/// speech endpoint, credential or special Web transport participates in this drill.
#[test]
#[ignore = "live Web drill: runs a real daemon and one loopback speech request until stopped"]
fn dictation_live_kernel_with_fake_speech_service() {
    assert_eq!(
        std::env::var("CHARIOX_DICTATION_LIVE_DRILL").as_deref(),
        Ok("1"),
        "explicit live-drill opt-in required"
    );
    let home = std::env::var("CHARIOX_HOME").expect("set a disposable CHARIOX_HOME");
    assert!(
        Path::new(&home).is_absolute(),
        "use an absolute disposable home"
    );
    let port: u16 = std::env::var("CHARIOX_KERNEL_PORT")
        .expect("set an own kernel port")
        .parse()
        .unwrap();
    assert_ne!(port, 0);
    let (url, request) = fake_service(401, r#"{"error":{"code":"invalid_api_key"}}"#);
    remote::LIVE_DRILL_ENDPOINT.set(url.clone()).unwrap();
    crate::slice::initialize_managed_docker_broker();
    crate::runtime_transport::initialize_kernel_local_auth_from_env().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .build()
        .unwrap();
    runtime.block_on(async {
        let app =
            crate::DaemonApp::bootstrap(crate::DaemonConfig::load_from_env().unwrap()).unwrap();
        app.run().await.unwrap();
    });
    // Wake the fixture listener on an early client failure so shutdown cannot hang.
    // The empty wake request then fails the RIFF assertion below.
    if !request.is_finished() {
        let _ = ureq::post(&url)
            .timeout(Duration::from_secs(1))
            .send_bytes(b"");
    }
    let bytes = request.join().unwrap();
    assert!(bytes.starts_with(b"POST "));
    assert!(bytes.windows(4).any(|window| window == b"RIFF"));
}

fn store_voice_key(
    vault: &UserCredentialVaultConfig,
    owner: &str,
    provider: crate::voice::VoiceProvider,
    value: &str,
) {
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .unwrap()
        .set_vault_secret(&crate::voice::vault_key(owner, provider).unwrap(), value)
        .unwrap();
}

fn service_with_local(
    name: &str,
    url: String,
    local_text: &str,
    install_model: bool,
) -> (
    PathBuf,
    Arc<DictationService>,
    Arc<ScriptedEngine>,
    UserCredentialVaultConfig,
) {
    let dir = scratch(name);
    let spec = spec_for("unused".into(), MODEL_BYTES);
    let engine = Arc::new(ScriptedEngine {
        heard: Mutex::default(),
        choices: Mutex::default(),
        text: local_text.into(),
        fail: false,
        released: AtomicUsize::new(0),
    });
    std::fs::create_dir_all(&dir).unwrap();
    if install_model {
        std::fs::write(spec.path(&dir), MODEL_BYTES).unwrap();
    }
    let mut service = DictationService::with_parts(dir.clone(), spec, engine.clone());
    Arc::get_mut(&mut service).unwrap().services = remote::SpeechServices::for_test(url);
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("dictation-r1360-{name}"),
        path: dir.join("vault.json").display().to_string(),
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
    (dir, service, engine, vault)
}

fn fake_service_bounded(
    status: u16,
    body: &'static str,
) -> (String, std::thread::JoinHandle<Option<Vec<u8>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/transcribe", listener.local_addr().unwrap());
    let task = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let size = String::from_utf8_lossy(&head)
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|value| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes).unwrap();
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        head.extend(bytes);
        Some(head)
    });
    (url, task)
}

#[tokio::test]
async fn row1360_shared_voice_vault_key_powers_dictation_and_isolates_owners() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"hola from shared voice key"}"#);
    let (dir, svc, vault) = service("r1360-shared-key", url);
    choose(&svc, DictationProvider::Openai).await;
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );

    let DictationResult::Status {
        status: owner_status,
    } = svc
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(owner_status.key_state, DictationKeyState::Saved);
    assert!(!serde_json::to_string(&owner_status)
        .unwrap()
        .contains("synthetic-shared-voice-key"));

    let DictationResult::Status {
        status: other_status,
    } = svc
        .handle_with_vault("other-user", DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(other_status.key_state, DictationKeyState::Missing);

    speech(&svc, OWNER).await;
    assert!(matches!(
        transcribe(&svc, OWNER, &vault).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "hola from shared voice key"
    ));
    let bytes = request
        .join()
        .unwrap()
        .expect("expected OpenAI transcription request");
    let req_text = String::from_utf8_lossy(&bytes);
    assert!(req_text.contains("Authorization: Bearer synthetic-shared-voice-key\r\n"));

    // Dictation-specific key takes precedence over the shared Voice key when both exist.
    let (url2, request2) = fake_service_bounded(200, r#"{"text":"dictation override"}"#);
    let (dir2, svc2, vault2) = service("r1360-override-key", url2);
    choose(&svc2, DictationProvider::Openai).await;
    store_voice_key(
        &vault2,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );
    store(
        &vault2,
        OWNER,
        DictationProvider::Openai,
        "synthetic-dictation-key",
    );
    speech(&svc2, OWNER).await;
    assert!(matches!(
        transcribe(&svc2, OWNER, &vault2).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "dictation override"
    ));
    let bytes2 = request2
        .join()
        .unwrap()
        .expect("expected override OpenAI transcription request");
    assert!(String::from_utf8_lossy(&bytes2)
        .contains("Authorization: Bearer synthetic-dictation-key\r\n"));

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let DictationResult::Status { status: locked } = svc
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(locked.key_state, DictationKeyState::Locked);

    crate::secret::lock_chariox_encrypted_vault(&vault2.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

#[tokio::test]
async fn row1360_quality_first_auto_selects_openai_with_bilingual_en_es_and_respects_overrides() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"Hello y hola mundo"}"#);
    let (dir, service, engine, vault) =
        service_with_local("r1360-quality-first", url, "local fallback words", true);
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );
    service
        .handle_with_vault(
            OWNER,
            DictationCommand::SetLanguages {
                languages: vec!["en".into(), "es".into()],
                auto_detect: false,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();

    // Without SetService, OWNER gets quality-first OpenAI; another user without a key stays Local.
    let DictationResult::Status {
        status: owner_status,
    } = service
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(owner_status.service, DictationProvider::Openai);
    assert!(owner_status.configured);
    assert_eq!(owner_status.key_state, DictationKeyState::Saved);

    let DictationResult::Status {
        status: other_status,
    } = service
        .handle_with_vault("other-user", DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(other_status.service, DictationProvider::Local);

    speech(&service, OWNER).await;
    assert!(matches!(
        transcribe(&service, OWNER, &vault).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "Hello y hola mundo"
    ));
    let bytes = request
        .join()
        .unwrap()
        .expect("expected quality-first OpenAI request");
    let req_text = String::from_utf8_lossy(&bytes);
    assert!(req_text.contains("name=\"model\"\r\n\r\ngpt-transcribe\r\n"));
    assert!(
        !req_text.contains("name=\"language\""),
        "bilingual EN+ES must omit OpenAI single-language override"
    );
    assert!(
        engine.heard.lock().unwrap().is_empty(),
        "local engine must not run when OpenAI succeeds"
    );

    // Explicit Local choice overrides quality-first OpenAI.
    choose(&service, DictationProvider::Local).await;
    let DictationResult::Status {
        status: local_status,
    } = service
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert_eq!(local_status.service, DictationProvider::Local);
    speech(&service, OWNER).await;
    assert!(matches!(
        transcribe(&service, OWNER, &vault).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "local fallback words"
    ));
    assert_eq!(engine.heard.lock().unwrap().len(), 1);

    // ClearService keeps dictation unconfigured even when a Voice OpenAI key exists.
    service
        .handle_with_vault(OWNER, DictationCommand::ClearService, Some(vault.clone()))
        .await
        .unwrap();
    let DictationResult::Status { status: cleared } = service
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("status")
    };
    assert!(!cleared.configured);
    assert_eq!(cleared.service, DictationProvider::Local);

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn row1360_quality_first_falls_back_to_local_and_surfaces_typed_errors() {
    // 1. Auto-selected OpenAI hitting quota with local model Ready falls back cleanly to local.
    let (url, req1) = fake_service_bounded(
        429,
        r#"{"error":{"type":"insufficient_quota","message":"synthetic-secret"}}"#,
    );
    let (dir1, svc1, eng1, vault1) =
        service_with_local("r1360-fb-quota", url, "[BLANK_AUDIO] hola local", true);
    store_voice_key(
        &vault1,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );
    speech(&svc1, OWNER).await;
    assert!(matches!(
        transcribe(&svc1, OWNER, &vault1).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "hola local"
    ));
    assert_eq!(eng1.heard.lock().unwrap().len(), 1);
    assert!(
        req1.join().unwrap().is_some(),
        "quality-first must attempt OpenAI before falling back to local"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault1.path).unwrap();
    let _ = std::fs::remove_dir_all(dir1);

    // 2. Auto-selected OpenAI hitting network 503 with local model Ready falls back cleanly.
    let (url2, req2) = fake_service_bounded(503, "upstream down");
    let (dir2, svc2, eng2, vault2) =
        service_with_local("r1360-fb-net", url2, "offline fallback", true);
    store_voice_key(
        &vault2,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );
    speech(&svc2, OWNER).await;
    assert!(matches!(
        transcribe(&svc2, OWNER, &vault2).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "offline fallback"
    ));
    assert_eq!(eng2.heard.lock().unwrap().len(), 1);
    assert!(
        req2.join().unwrap().is_some(),
        "quality-first must attempt OpenAI before offline fallback"
    );
    crate::secret::lock_chariox_encrypted_vault(&vault2.path).unwrap();
    let _ = std::fs::remove_dir_all(dir2);

    // 3. Auto-selected OpenAI hitting quota with NO local model surfaces dictation_quota
    // even when /error/code is a non-quota string or null shadowing /error/type.
    for body in [
        r#"{"error":{"type":"insufficient_quota","code":null,"message":"synthetic-secret"}}"#,
        r#"{"error":{"type":"insufficient_quota","code":"billing_error","message":"synthetic-secret"}}"#,
    ] {
        let (url3, req3) = fake_service_bounded(400, body);
        let (dir3, svc3, _, vault3) =
            service_with_local("r1360-nolocal-quota", url3, "unused", false);
        store_voice_key(
            &vault3,
            OWNER,
            crate::voice::VoiceProvider::Openai,
            "synthetic-shared-voice-key",
        );
        speech(&svc3, OWNER).await;
        let err3 = transcribe(&svc3, OWNER, &vault3).await.unwrap_err();
        assert!(
            matches!(&err3, DaemonError::RelayTransport { code, .. } if code == "dictation_quota"),
            "expected dictation_quota for {body}, got {err3:?}"
        );
        assert!(req3.join().unwrap().is_some());
        crate::secret::lock_chariox_encrypted_vault(&vault3.path).unwrap();
        let _ = std::fs::remove_dir_all(dir3);
    }

    // 4. Explicitly selected OpenAI hitting quota with NO local model still surfaces dictation_quota.
    let (url4, req4) = fake_service_bounded(429, r#"{"error":{"code":"insufficient_quota"}}"#);
    let (dir4, svc4, eng4, vault4) =
        service_with_local("r1360-explicit-quota-nolocal", url4, "unused", false);
    choose(&svc4, DictationProvider::Openai).await;
    store_voice_key(
        &vault4,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );
    speech(&svc4, OWNER).await;
    let err4 = transcribe(&svc4, OWNER, &vault4).await.unwrap_err();
    assert!(
        matches!(&err4, DaemonError::RelayTransport { code, .. } if code == "dictation_quota"),
        "expected dictation_quota when no local model is ready, got {err4:?}"
    );
    assert!(eng4.heard.lock().unwrap().is_empty());
    assert!(req4.join().unwrap().is_some());
    crate::secret::lock_chariox_encrypted_vault(&vault4.path).unwrap();
    let _ = std::fs::remove_dir_all(dir4);
}

#[tokio::test(start_paused = true)]
async fn row1360_fallback_local_failure_releases_model_and_logs_local_provider_with_fallback_reason(
) {
    let logs = crate::logging::capture::start();
    let (url, req) = fake_service_bounded(429, r#"{"error":{"code":"insufficient_quota"}}"#);
    let dir = scratch("r1360-fb-fail-release");
    let spec = spec_for("unused".into(), MODEL_BYTES);
    let engine = Arc::new(ScriptedEngine {
        heard: Mutex::default(),
        choices: Mutex::default(),
        text: "unused".into(),
        fail: true,
        released: AtomicUsize::new(0),
    });
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(spec.path(&dir), MODEL_BYTES).unwrap();
    let mut svc = DictationService::with_parts(dir.clone(), spec, engine.clone());
    Arc::get_mut(&mut svc).unwrap().services = remote::SpeechServices::for_test(url);
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "dictation-r1360-fb-fail-release".into(),
        path: dir.join("vault.json").display().to_string(),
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
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-shared-voice-key",
    );

    speech(&svc, OWNER).await;
    let err = transcribe(&svc, OWNER, &vault).await.unwrap_err();
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, .. } if code == "dictation_transcription_failed"),
        "expected local fallback failure, got {err:?}"
    );
    assert!(req.join().unwrap().is_some());

    // Local model must still be released after the idle timeout even when fallback fails.
    tokio::time::sleep(crate::speech_rest::SOON - Duration::from_secs(1)).await;
    assert_eq!(engine.released.load(Ordering::SeqCst), 0, "not yet idle");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(engine.released.load(Ordering::SeqCst), 1);

    let matching: Vec<String> = logs
        .records()
        .into_iter()
        .filter(|line| {
            line.starts_with("dictation ")
                && line.contains("\"provider\":\"local\"")
                && line.contains("\"fallback_reason\":\"dictation_quota\"")
                && line.contains("\"error_code\":\"dictation_transcription_failed\"")
        })
        .collect();
    assert!(
        !matching.is_empty(),
        "expected dictation log with local provider and fallback_reason: {:?}",
        logs.records()
    );

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn row1430_explicit_remote_falls_back_to_ready_local_on_network_failure_and_timeout() {
    let logs = crate::logging::capture::start();

    // 1. Explicitly selected OpenAI hitting an unreachable/503 endpoint falls back to a ready
    // local model (e.g. Parakeet on phone) and logs provider=local, auto_selected=false,
    // fallback_reason=dictation_network.
    let (url1, req1) = fake_service_bounded(503, "upstream down");
    let (dir1, svc1, eng1, vault1) = service_with_local(
        "r1430-explicit-net-fb",
        url1,
        "[BLANK_AUDIO] hola offline",
        true,
    );
    choose(&svc1, DictationProvider::Openai).await;
    store(
        &vault1,
        OWNER,
        DictationProvider::Openai,
        "synthetic-openai-key",
    );
    speech(&svc1, OWNER).await;
    assert!(matches!(
        transcribe(&svc1, OWNER, &vault1).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "hola offline"
    ));
    assert_eq!(eng1.heard.lock().unwrap().len(), 1);
    assert!(req1.join().unwrap().is_some());
    let matching: Vec<String> = logs
        .records()
        .into_iter()
        .filter(|line| {
            line.starts_with("dictation ")
                && line.contains("\"provider\":\"local\"")
                && line.contains("\"auto_selected\":false")
                && line.contains("\"fallback_reason\":\"dictation_network\"")
                && line.contains("\"empty\":false")
        })
        .collect();
    assert!(
        !matching.is_empty(),
        "expected dictation log with explicit-remote offline fallback: {:?}",
        logs.records()
    );
    crate::secret::lock_chariox_encrypted_vault(&vault1.path).unwrap();
    let _ = std::fs::remove_dir_all(dir1);

    // 2. Explicitly selected OpenAI with a ready local model hitting a blackholed socket (TCP
    // connected, no HTTP response) times out once (no second retry hang on a reused keep-alive
    // socket) and falls back cleanly to local.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_thread = accepts.clone();
    let blackhole = std::thread::spawn(move || {
        use std::io::Write as _;
        let (mut stream, _) = listener.accept().unwrap();
        accepts_thread.fetch_add(1, Ordering::SeqCst);
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut req_buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut req_buf).unwrap_or(0);
            if n == 0 || req_buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        while stream.read(&mut req_buf).unwrap_or(0) > 0 {}
        let body = r#"{"text":"warmed"}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(reply.as_bytes());
        let _ = stream.flush();
        listener.set_nonblocking(true).unwrap();
        let mut extra = Vec::new();
        while stop_rx.try_recv().is_err() {
            if let Ok((s2, _)) = listener.accept() {
                accepts_thread.fetch_add(1, Ordering::SeqCst);
                extra.push(s2);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(extra);
        drop(stream);
    });
    let dir2 = scratch("r1430-blackhole-fb");
    let spec2 = spec_for("unused".into(), MODEL_BYTES);
    let eng2 = Arc::new(ScriptedEngine {
        heard: Mutex::default(),
        choices: Mutex::default(),
        text: "blackhole recovered locally".into(),
        fail: false,
        released: AtomicUsize::new(0),
    });
    std::fs::create_dir_all(&dir2).unwrap();
    std::fs::write(spec2.path(&dir2), MODEL_BYTES).unwrap();
    let mut svc2 = DictationService::with_parts(dir2.clone(), spec2, eng2.clone());
    Arc::get_mut(&mut svc2).unwrap().services = remote::SpeechServices::for_test_with_final_timeout(
        format!("http://{addr}/v1/audio/transcriptions"),
        Duration::from_millis(250),
    );
    let vault2 = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "dictation-r1430-blackhole".into(),
        path: dir2.join("vault.json").display().to_string(),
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
    choose(&svc2, DictationProvider::Openai).await;
    store(
        &vault2,
        OWNER,
        DictationProvider::Openai,
        "synthetic-openai-key",
    );

    speech(&svc2, OWNER).await;
    assert!(matches!(
        transcribe(&svc2, OWNER, &vault2).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "warmed"
    ));

    speech(&svc2, OWNER).await;
    let started = std::time::Instant::now();
    assert!(matches!(
        transcribe(&svc2, OWNER, &vault2).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "blackhole recovered locally"
    ));
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "blackholed reused socket must not double-timeout: {:?}",
        started.elapsed()
    );
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "timed-out reused socket must not open a redundant second connection"
    );
    assert_eq!(eng2.heard.lock().unwrap().len(), 1);
    let _ = stop_tx.send(());
    blackhole.join().unwrap();
    crate::secret::lock_chariox_encrypted_vault(&vault2.path).unwrap();
    let _ = std::fs::remove_dir_all(dir2);

    // 3. Explicitly selected OpenAI hitting 401 (bad key) falls back via the shared error list when
    // local is ready, and still surfaces dictation_bad_key when no local model is ready.
    let (url3, req3) = fake_service_bounded(401, r#"{"error":{"code":"invalid_api_key"}}"#);
    let (dir3, svc3, eng3, vault3) = service_with_local(
        "r1430-explicit-badkey-ready",
        url3,
        "bad key recovered locally",
        true,
    );
    choose(&svc3, DictationProvider::Openai).await;
    store(
        &vault3,
        OWNER,
        DictationProvider::Openai,
        "synthetic-openai-key",
    );
    speech(&svc3, OWNER).await;
    assert!(matches!(
        transcribe(&svc3, OWNER, &vault3).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "bad key recovered locally"
    ));
    assert_eq!(eng3.heard.lock().unwrap().len(), 1);
    assert!(req3.join().unwrap().is_some());
    crate::secret::lock_chariox_encrypted_vault(&vault3.path).unwrap();
    let _ = std::fs::remove_dir_all(dir3);

    let (url4, req4) = fake_service_bounded(401, r#"{"error":{"code":"invalid_api_key"}}"#);
    let (dir4, svc4, eng4, vault4) =
        service_with_local("r1430-explicit-badkey-nolocal", url4, "unused", false);
    choose(&svc4, DictationProvider::Openai).await;
    store(
        &vault4,
        OWNER,
        DictationProvider::Openai,
        "synthetic-openai-key",
    );
    speech(&svc4, OWNER).await;
    let err4 = transcribe(&svc4, OWNER, &vault4).await.unwrap_err();
    assert!(
        matches!(&err4, DaemonError::RelayTransport { code, .. } if code == "dictation_bad_key"),
        "expected dictation_bad_key when no local model is ready, got {err4:?}"
    );
    assert!(eng4.heard.lock().unwrap().is_empty());
    assert!(req4.join().unwrap().is_some());
    crate::secret::lock_chariox_encrypted_vault(&vault4.path).unwrap();
    let _ = std::fs::remove_dir_all(dir4);
}

#[tokio::test]
async fn row1430_explicit_remote_partial_falls_back_to_fast_local_on_network_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/v1/audio/transcriptions",
        listener.local_addr().unwrap()
    );
    drop(listener);
    let (dir, svc, eng, vault) =
        service_with_local("r1430-partial-net-fb", url, "live offline partial", true);
    choose(&svc, DictationProvider::Openai).await;
    store(
        &vault,
        OWNER,
        DictationProvider::Openai,
        "synthetic-openai-key",
    );
    let samples = DICTATION_SAMPLE_RATE_HZ as usize * 11 / 10;
    let mut pcm = Vec::with_capacity(samples * 2);
    for idx in 0..samples {
        let s = if (idx / 20) % 2 == 0 {
            6000i16
        } else {
            -6000i16
        };
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    svc.handle_with_vault(
        OWNER,
        DictationCommand::AppendAudio {
            upload_id: "partial-offline".into(),
            offset: 0,
            pcm_base64: base64::engine::general_purpose::STANDARD.encode(&pcm),
        },
        Some(vault.clone()),
    )
    .await
    .unwrap();
    let reply = svc
        .handle_with_vault(
            OWNER,
            DictationCommand::TranscribePartial {
                upload_id: "partial-offline".into(),
                context: None,
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();
    assert!(
        matches!(reply, DictationResult::PartialTranscript { ref text, .. } if text == "live offline partial"),
        "expected local fallback partial transcript, got {reply:?}"
    );
    assert_eq!(eng.heard.lock().unwrap().len(), 1);
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

fn spawn_repeated_service(
    status: u16,
    body: &'static str,
    max_requests: usize,
) -> (
    String,
    Arc<AtomicUsize>,
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        use std::io::Write as _;
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !stop_bg.load(Ordering::SeqCst)
            && hits_bg.load(Ordering::SeqCst) < max_requests
            && std::time::Instant::now() < deadline
        {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                head.push(byte[0]);
            }
            let content_length = String::from_utf8_lossy(&head)
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            let mut payload = vec![0u8; content_length];
            let _ = stream.read_exact(&mut payload);
            let reply = format!(
                "HTTP/1.1 {status} ERR\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    });
    (
        format!("http://{addr}/v1/audio/transcriptions"),
        hits,
        stop,
        handle,
    )
}

#[tokio::test]
async fn row2433_explicit_remote_no_credit_falls_back_to_ready_local_for_dictation_and_partials() {
    let logs = crate::logging::capture::start();

    let cases = [
        (
            "openai-429",
            DictationProvider::Openai,
            429u16,
            r#"{"error":{"code":"insufficient_quota","type":"insufficient_quota","message":"quota"}}"#,
        ),
        (
            "openai-billing-hard-limit",
            DictationProvider::Openai,
            400u16,
            r#"{"error":{"code":"billing_hard_limit_reached","message":"hard limit"}}"#,
        ),
        (
            "elevenlabs-402",
            DictationProvider::Elevenlabs,
            402u16,
            r#"{"detail":{"status":"payment_required","message":"no credit"}}"#,
        ),
        (
            "elevenlabs-401-quota",
            DictationProvider::Elevenlabs,
            401u16,
            r#"{"detail":{"status":"quota_exceeded","message":"no credit"}}"#,
        ),
    ];

    for (tag, provider, status, body) in cases {
        // 1. With a ready local model: both live partial and final Transcribe fall back on the same
        // recording without raising a billing error.
        let (url, hits, stop, server) = spawn_repeated_service(status, body, 2);
        let (dir, svc, eng, vault) = service_with_local(
            &format!("r2433-ready-{tag}"),
            url,
            "[BLANK_AUDIO] words from local model",
            true,
        );
        choose(&svc, provider).await;
        store(&vault, OWNER, provider, "synthetic-provider-key");

        let samples = DICTATION_SAMPLE_RATE_HZ as usize * 11 / 10;
        let mut pcm = Vec::with_capacity(samples * 2);
        for idx in 0..samples {
            let s = if (idx / 20) % 2 == 0 {
                6000i16
            } else {
                -6000i16
            };
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let upload_id = format!("r2433-{tag}");
        svc.handle_with_vault(
            OWNER,
            DictationCommand::AppendAudio {
                upload_id: upload_id.clone(),
                offset: 0,
                pcm_base64: base64::engine::general_purpose::STANDARD.encode(&pcm),
            },
            Some(vault.clone()),
        )
        .await
        .unwrap();

        let partial = svc
            .handle_with_vault(
                OWNER,
                DictationCommand::TranscribePartial {
                    upload_id: upload_id.clone(),
                    context: None,
                },
                Some(vault.clone()),
            )
            .await
            .unwrap();
        assert!(
            matches!(partial, DictationResult::PartialTranscript { ref text, .. } if text == "words from local model"),
            "{tag}: expected local partial fallback on no credit, got {partial:?}"
        );

        let final_reply = svc
            .handle_with_vault(
                OWNER,
                DictationCommand::Transcribe {
                    upload_id,
                    context: None,
                },
                Some(vault.clone()),
            )
            .await
            .unwrap();
        assert!(
            matches!(final_reply, DictationResult::Transcript { ref text, .. } if text == "words from local model"),
            "{tag}: expected local final fallback on the same recording, got {final_reply:?}"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "{tag}: remote must be tried first"
        );
        assert_eq!(
            eng.heard.lock().unwrap().len(),
            2,
            "{tag}: ready local model handles both partial and final after remote no-credit"
        );
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();
        crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
        let _ = std::fs::remove_dir_all(dir);

        // 2. Without a ready local model: today's billing/quota message still surfaces.
        let (url_nl, req_nl) = fake_service_bounded(status, body);
        let (dir_nl, svc_nl, eng_nl, vault_nl) =
            service_with_local(&format!("r2433-nolocal-{tag}"), url_nl, "unused", false);
        choose(&svc_nl, provider).await;
        store(&vault_nl, OWNER, provider, "synthetic-provider-key");
        speech(&svc_nl, OWNER).await;
        let err = transcribe(&svc_nl, OWNER, &vault_nl).await.unwrap_err();
        assert!(
            matches!(
                &err,
                DaemonError::RelayTransport { code, message, .. }
                    if code == "dictation_quota" && message.contains("billing")
            ),
            "{tag}: expected billing dictation_quota when no local model is ready, got {err:?}"
        );
        assert!(eng_nl.heard.lock().unwrap().is_empty());
        assert!(req_nl.join().unwrap().is_some());
        crate::secret::lock_chariox_encrypted_vault(&vault_nl.path).unwrap();
        let _ = std::fs::remove_dir_all(dir_nl);
    }

    let matching: Vec<String> = logs
        .records()
        .into_iter()
        .filter(|line| {
            line.starts_with("dictation ")
                && line.contains("\"provider\":\"local\"")
                && line.contains("\"auto_selected\":false")
                && line.contains("\"fallback_reason\":\"dictation_quota\"")
                && line.contains("\"empty\":false")
        })
        .collect();
    assert!(
        matching.len() >= cases.len(),
        "expected quiet fallback_reason=dictation_quota log for every case: {:?}",
        matching
    );
}

#[test]
fn row2433_shared_fallback_error_code_covers_all_remote_fallback_failures() {
    // Verify the single shared error list covers every remote fallback failure and excludes
    // non-fallback errors.
    for code in [
        "dictation_quota",
        "dictation_network",
        "dictation_bad_key",
        "dictation_transcription_failed",
    ] {
        let err = DaemonError::RelayTransport {
            operation: "dictation",
            code: code.to_string(),
            message: "synthetic".to_string(),
            retryable: true,
        };
        assert_eq!(fallback_error_code(&err), Some(code));
    }
    for code in ["dictation_model_missing", "dictation_audio_too_long"] {
        let err = DaemonError::RelayTransport {
            operation: "dictation",
            code: code.to_string(),
            message: "synthetic".to_string(),
            retryable: false,
        };
        assert_eq!(fallback_error_code(&err), None);
    }
}

#[tokio::test]
async fn row3142_talk_key_without_local_model_stays_local_and_never_calls_openai() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"must never be called"}"#);
    let (dir, svc, engine, vault) =
        service_with_local("r3142-talk-no-model", url, "unused", false);
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-talk-openai-key",
    );

    let DictationResult::Status { status } = svc
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("expected Status");
    };
    assert_eq!(
        status.service,
        DictationProvider::Local,
        "a Talk OpenAI key must never switch dictation to OpenAI"
    );
    assert!(
        !status.configured,
        "unconfigured local dictation must stay unconfigured until the person chooses"
    );
    assert_eq!(status.key_state, DictationKeyState::NotRequired);

    speech(&svc, OWNER).await;
    let err = transcribe(&svc, OWNER, &vault).await.unwrap_err();
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, .. } if code == "dictation_model_missing"),
        "expected dictation_model_missing without a local model, got {err:?}"
    );
    assert!(engine.heard.lock().unwrap().is_empty());
    assert!(
        request.join().unwrap().is_none(),
        "must send zero requests to OpenAI when dictation is local"
    );

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn row3142_talk_key_with_local_model_ready_uses_local_and_never_calls_openai() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"must never be called"}"#);
    let (dir, svc, engine, vault) =
        service_with_local("r3142-talk-local-ready", url, "local speech words", true);
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-talk-openai-key",
    );

    let DictationResult::Status { status } = svc
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("expected Status");
    };
    assert_eq!(status.service, DictationProvider::Local);
    assert!(status.configured);
    assert_eq!(status.key_state, DictationKeyState::NotRequired);

    speech(&svc, OWNER).await;
    assert!(matches!(
        transcribe(&svc, OWNER, &vault).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "local speech words"
    ));
    assert_eq!(engine.heard.lock().unwrap().len(), 1);
    assert!(
        request.join().unwrap().is_none(),
        "must never call OpenAI when local dictation is ready and only a Talk key is saved"
    );

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn row3142_explicit_dictation_openai_choice_stays_and_ignores_talk_key() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"explicit dictation openai"}"#);
    let (dir, svc, _, vault) = service_with_local("r3142-explicit-openai", url, "local", true);
    choose(&svc, DictationProvider::Openai).await;
    // A Talk/Voice OpenAI key alone must NOT satisfy explicit dictation OpenAI either.
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-talk-only-key",
    );
    let DictationResult::Status { status: missing } = svc
        .handle_with_vault(OWNER, DictationCommand::Status, Some(vault.clone()))
        .await
        .unwrap()
    else {
        panic!("expected Status");
    };
    assert_eq!(missing.service, DictationProvider::Openai);
    assert_eq!(missing.key_state, DictationKeyState::Missing);

    speech(&svc, OWNER).await;
    let err = transcribe(&svc, OWNER, &vault).await.unwrap_err();
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, .. } if code == "dictation_no_key"),
        "Talk key must not be reused for dictation, got {err:?}"
    );

    // Saving a dictation-specific OpenAI key makes the explicit choice work.
    store(
        &vault,
        OWNER,
        DictationProvider::Openai,
        "synthetic-dictation-openai-key",
    );
    speech(&svc, OWNER).await;
    assert!(matches!(
        transcribe(&svc, OWNER, &vault).await.unwrap(),
        DictationResult::Transcript { text, .. } if text == "explicit dictation openai"
    ));
    let bytes = request
        .join()
        .unwrap()
        .expect("explicit OpenAI dictation with its own key must call OpenAI");
    assert!(String::from_utf8_lossy(&bytes)
        .contains("Authorization: Bearer synthetic-dictation-openai-key\r\n"));

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn row3142_local_error_never_falls_back_to_remote_service() {
    let (url, request) = fake_service_bounded(200, r#"{"text":"must never be called"}"#);
    let dir = scratch("r3142-local-err-no-remote");
    let spec = spec_for("unused".into(), MODEL_BYTES);
    let engine = Arc::new(ScriptedEngine {
        heard: Mutex::default(),
        choices: Mutex::default(),
        text: "unused".into(),
        fail: true,
        released: AtomicUsize::new(0),
    });
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(spec.path(&dir), MODEL_BYTES).unwrap();
    let mut svc = DictationService::with_parts(dir.clone(), spec, engine.clone());
    Arc::get_mut(&mut svc).unwrap().services = remote::SpeechServices::for_test(url);
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "dictation-r3142-local-err".into(),
        path: dir.join("vault.json").display().to_string(),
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
    // Save both a Talk key and a dictation OpenAI key while service stays Local.
    store_voice_key(
        &vault,
        OWNER,
        crate::voice::VoiceProvider::Openai,
        "synthetic-talk-key",
    );
    store(
        &vault,
        OWNER,
        DictationProvider::Openai,
        "synthetic-dictation-key",
    );

    speech(&svc, OWNER).await;
    let err = transcribe(&svc, OWNER, &vault).await.unwrap_err();
    assert!(
        matches!(&err, DaemonError::RelayTransport { code, .. } if code == "dictation_transcription_failed"),
        "expected local transcription failure, got {err:?}"
    );
    assert_eq!(engine.heard.lock().unwrap().len(), 1);
    assert!(
        request.join().unwrap().is_none(),
        "local dictation error must never fall back to a remote speech service"
    );

    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
