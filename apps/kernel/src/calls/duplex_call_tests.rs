//! Row 1053 unit and loopback WebSocket integration tests for the full-duplex
//! call-agent voice engine (OpenAI Realtime + Gemini Live, guidance, delegation,
//! barge-in, hand-over, hang-up, and matching-agent policy).
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use tokio_tungstenite::tungstenite::Message;

use super::agent_loop::{
    BufferCallAudioSink, CallAgentResponder, CallAgentTurn, CallFuture, CallLoopEvent,
    CallTranscriber, OutboundFrameResult,
};
use super::bridge::{CallAudioUse, LoopbackCallBridge, DEFAULT_CALL_SAMPLE_RATE_HZ};
use super::duplex_call::{
    DuplexCallConfig, DuplexCallEvent, DuplexCallState, DuplexCallTranscriptSpeaker,
    CALL_DISCLOSURE_INCOMING, DEFAULT_DUPLEX_LATENCY_TARGET_MS,
};
use super::modem::{MockModemBackend, ModemCall};
use super::policy::{CallAgentChoice, CallPolicy, CallVoiceEngineMode, ResolvedCallVoiceEngine};
use super::{CallService, CascadeCallParts, StartedCallVoice};
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::dictation::streaming::{
    CALL_HANGOVER_FRAMES, CALL_MIN_SPEECH_FRAMES, CALL_MIN_UTTERANCE_SPEECH_FRAMES, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine};
use crate::voice_capabilities::duplex::{DUPLEX_AGENT_TOOL_NAME, OPENAI_REALTIME_SAMPLE_RATE_HZ};
use crate::voice_capabilities::{
    duplex_vault_key, AgentPromptHandler, DuplexSessionManager, KernelVaultKeyResolver,
    SpokenAgentToolBridge, GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ,
};

const OWNER_ID: &str = "phone-owner-1053";
const SYNTHETIC_OPENAI_KEY: &str = "sk-row1053-synthetic-openai-key";
const SYNTHETIC_GEMINI_KEY: &str = "gm-row1053-synthetic-gemini-key";
const SYNTHETIC_PASSPHRASE: &str = "synthetic-row1053-passphrase";

fn error_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code.as_str(),
        other => panic!("expected RelayTransport error, got {other:?}"),
    }
}

fn setup_vault(dir: &Path, unlocked: bool) -> UserCredentialVaultConfig {
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: "row1053-duplex-call-test".to_owned(),
        path: dir.join("vault.json").display().to_string(),
        ..Default::default()
    };
    std::fs::create_dir_all(dir).unwrap();
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        SYNTHETIC_PASSPHRASE,
    )
    .unwrap();
    if unlocked {
        crate::secret::unlock_chariox_encrypted_vault(
            &vault.path,
            SYNTHETIC_PASSPHRASE,
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
    }
    vault
}

fn store_key(vault: &UserCredentialVaultConfig, provider_id: &str, secret: &str) {
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .unwrap()
        .set_vault_secret(&duplex_vault_key(OWNER_ID, provider_id), secret)
        .unwrap();
}

fn setup_active_incoming_call(
    dir: &Path,
    policy: CallPolicy,
) -> (Arc<CallService>, Arc<LoopbackCallBridge>, ModemCall) {
    let backend = Arc::new(MockModemBackend::new());
    let incoming = backend
        .simulate_incoming_call("0", "+15551234567")
        .expect("simulate incoming call");
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_parts(dir.join("calls"), backend, bridge.clone());
    service.update_policy(policy).unwrap();
    (service, bridge, incoming)
}

fn pcm_tone(sample_rate_hz: u32, duration_ms: u32, amplitude: i16) -> Vec<u8> {
    let samples = ((sample_rate_hz as usize) * (duration_ms as usize)) / 1_000;
    let mut bytes = Vec::with_capacity(samples * 2);
    for idx in 0..samples {
        let value = if idx % 2 == 0 { amplitude } else { -amplitude };
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[test]
fn row1053_policy_resolves_duplex_engine_and_enforces_matching_agent_type() {
    let mut policy = CallPolicy::default();
    assert_eq!(
        error_code(&policy.resolve_call_voice_engine(&["openai"]).unwrap_err()),
        "calls_no_call_agent"
    );

    // Codex call agent pairs with OpenAI Realtime when configured.
    policy.call_agent = Some(CallAgentChoice {
        provider: "codex".to_owned(),
        model: "gpt-5".to_owned(),
        account_id: None,
        voice_engine: CallVoiceEngineMode::Auto,
        duplex_provider: None,
        voice: Some("verse".to_owned()),
        require_matching_agent_provider: true,
    });
    assert_eq!(
        policy.resolve_call_voice_engine(&["openai"]).unwrap(),
        ResolvedCallVoiceEngine::Duplex {
            provider_id: "openai".to_owned(),
            voice: Some("verse".to_owned()),
        }
    );

    // Without OpenAI key in Vault: Auto falls back to Cascade; explicit Duplex refuses with voice_no_key.
    assert!(matches!(
        policy.resolve_call_voice_engine(&[]).unwrap(),
        ResolvedCallVoiceEngine::Cascade {
            fallback_reason: Some(_)
        }
    ));
    policy.call_agent.as_mut().unwrap().voice_engine = CallVoiceEngineMode::Duplex;
    assert_eq!(
        error_code(&policy.resolve_call_voice_engine(&[]).unwrap_err()),
        "voice_no_key"
    );

    // Antigravity call agent pairs with Gemini Live.
    policy.call_agent = Some(CallAgentChoice {
        provider: "antigravity".to_owned(),
        model: "gemini-2.5-pro".to_owned(),
        account_id: Some("acct-1".to_owned()),
        voice_engine: CallVoiceEngineMode::Duplex,
        duplex_provider: None,
        voice: None,
        require_matching_agent_provider: true,
    });
    assert_eq!(
        policy.resolve_call_voice_engine(&["gemini"]).unwrap(),
        ResolvedCallVoiceEngine::Duplex {
            provider_id: "gemini".to_owned(),
            voice: None,
        }
    );

    // Mismatched agent provider (claude + openai) is refused under require_matching_agent_provider=true.
    policy.call_agent = Some(CallAgentChoice {
        provider: "claude".to_owned(),
        model: "claude-sonnet".to_owned(),
        account_id: None,
        voice_engine: CallVoiceEngineMode::Duplex,
        duplex_provider: Some("openai".to_owned()),
        voice: None,
        require_matching_agent_provider: true,
    });
    assert_eq!(
        error_code(&policy.resolve_call_voice_engine(&["openai"]).unwrap_err()),
        "calls_duplex_agent_mismatch"
    );

    // When require_matching_agent_provider is relaxed, explicit duplex_provider is allowed.
    policy
        .call_agent
        .as_mut()
        .unwrap()
        .require_matching_agent_provider = false;
    assert_eq!(
        policy.resolve_call_voice_engine(&["openai"]).unwrap(),
        ResolvedCallVoiceEngine::Duplex {
            provider_id: "openai".to_owned(),
            voice: None,
        }
    );

    // Explicit Cascade never picks Duplex even when keys exist.
    policy.call_agent.as_mut().unwrap().voice_engine = CallVoiceEngineMode::Cascade;
    assert_eq!(
        policy
            .resolve_call_voice_engine(&["openai", "gemini"])
            .unwrap(),
        ResolvedCallVoiceEngine::Cascade {
            fallback_reason: None
        }
    );
}

#[derive(Clone, Default)]
struct RecordedHandshake {
    uri: Arc<Mutex<String>>,
    headers: Arc<Mutex<Vec<(String, String)>>>,
}

impl Callback for RecordedHandshake {
    fn on_request(self, req: &Request, response: Response) -> Result<Response, ErrorResponse> {
        *self.uri.lock().unwrap() = req.uri().to_string();
        let mut headers = self.headers.lock().unwrap();
        for (name, value) in req.headers() {
            if let Ok(text) = value.to_str() {
                headers.push((name.as_str().to_ascii_lowercase(), text.to_owned()));
            }
        }
        Ok(response)
    }
}

#[tokio::test]
async fn row1053_openai_realtime_full_duplex_call_latency_guidance_delegation_barge_in_and_handover(
) {
    let temp = TestTempDir::new("row1053-openai-call");
    let vault = setup_vault(temp.path(), true);
    store_key(&vault, "openai", SYNTHETIC_OPENAI_KEY);

    let recorded = RecordedHandshake::default();
    let received_frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handshake = recorded.clone();
    let frames_for_server = Arc::clone(&received_frames);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_hdr_async(stream, handshake)
            .await
            .unwrap();
        let (mut write, mut read) = ws.split();
        let mut active_guidance = String::new();
        let mut saw_audio = false;
        let mut triggered_delegation = false;

        while let Some(Ok(msg)) = read.next().await {
            let Message::Text(text) = msg else {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
                continue;
            };
            let frame: Value = serde_json::from_str(&text).unwrap();
            let kind = frame
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            frames_for_server.lock().unwrap().push(frame.clone());

            match kind.as_str() {
                "input_audio_buffer.append" if !saw_audio => {
                    saw_audio = true;
                    // Emit caller transcript + immediate 24 kHz voice answer.
                    let audio_24k = pcm_tone(OPENAI_REALTIME_SAMPLE_RATE_HZ, 60, 4_000);
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&audio_24k);
                    write
                        .send(Message::Text(
                            json!({
                                "type": "conversation.item.input_audio_transcription.completed",
                                "transcript": "Hi, can we meet this week?"
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    write
                        .send(Message::Text(
                            json!({ "type": "response.created" }).to_string().into(),
                        ))
                        .await
                        .unwrap();
                    write
                        .send(Message::Text(
                            json!({ "type": "response.audio.delta", "delta": encoded })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    write
                        .send(Message::Text(
                            json!({
                                "type": "response.audio_transcript.delta",
                                "delta": "Hello, this is the automated assistant. Let me check the schedule."
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    write
                        .send(Message::Text(
                            json!({ "type": "response.done" }).to_string().into(),
                        ))
                        .await
                        .unwrap();
                }
                "conversation.item.create" => {
                    let item = &frame["item"];
                    if item["role"] == "system" {
                        if let Some(note) = item["content"][0]["text"].as_str() {
                            active_guidance = note.to_owned();
                        }
                    }
                }
                "response.create" => {
                    if !active_guidance.is_empty() && !triggered_delegation {
                        triggered_delegation = true;
                        let reply = if active_guidance.contains("Thursday at 3pm") {
                            "Thursday at 3pm works great for us."
                        } else {
                            "Still checking."
                        };
                        let audio_24k = pcm_tone(OPENAI_REALTIME_SAMPLE_RATE_HZ, 40, 3_500);
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&audio_24k);
                        write
                            .send(Message::Text(
                                json!({ "type": "response.created" }).to_string().into(),
                            ))
                            .await
                            .unwrap();
                        write
                            .send(Message::Text(
                                json!({ "type": "response.audio.delta", "delta": encoded })
                                    .to_string()
                                    .into(),
                            ))
                            .await
                            .unwrap();
                        write
                            .send(Message::Text(
                                json!({
                                    "type": "response.audio_transcript.delta",
                                    "delta": reply
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                        write
                            .send(Message::Text(
                                json!({ "type": "response.done" }).to_string().into(),
                            ))
                            .await
                            .unwrap();

                        // Delegate a question to the supervising Call Agent.
                        write
                            .send(Message::Text(
                                json!({
                                    "type": "response.function_call_arguments.done",
                                    "call_id": "call-tool-1053",
                                    "name": DUPLEX_AGENT_TOOL_NAME,
                                    "arguments": json!({ "prompt": "What is the office address?" }).to_string(),
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                    } else if triggered_delegation {
                        // Start a response and immediately trigger caller barge-in!
                        let audio_24k = pcm_tone(OPENAI_REALTIME_SAMPLE_RATE_HZ, 40, 2_500);
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&audio_24k);
                        write
                            .send(Message::Text(
                                json!({ "type": "response.created" }).to_string().into(),
                            ))
                            .await
                            .unwrap();
                        write
                            .send(Message::Text(
                                json!({ "type": "response.audio.delta", "delta": encoded })
                                    .to_string()
                                    .into(),
                            ))
                            .await
                            .unwrap();
                        write
                            .send(Message::Text(
                                json!({ "type": "input_audio_buffer.speech_started" })
                                    .to_string()
                                    .into(),
                            ))
                            .await
                            .unwrap();
                    }
                }
                _ => {}
            }
        }
    });

    let policy = CallPolicy {
        call_agent: Some(CallAgentChoice {
            provider: "codex".to_owned(),
            model: "gpt-5".to_owned(),
            account_id: None,
            voice_engine: CallVoiceEngineMode::Duplex,
            duplex_provider: None,
            voice: Some("alloy".to_owned()),
            require_matching_agent_provider: true,
        }),
        ..CallPolicy::default()
    };
    let (calls, bridge, incoming) = setup_active_incoming_call(temp.path(), policy);
    calls
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .unwrap();

    let duplex_sessions = DuplexSessionManager::with_test_config(
        Arc::new(KernelVaultKeyResolver),
        Some(format!("ws://{addr}/v1/realtime")),
        2,
        16,
    );
    let sink = Arc::new(BufferCallAudioSink::new());
    let agent_handler: AgentPromptHandler = Arc::new(|invocation| {
        Box::pin(async move {
            assert_eq!(invocation.room_session_id, "phone-room");
            assert_eq!(invocation.agent_id, "call-agent-1");
            Ok(
                "```bash\ncat address.txt\n```\nThe office is at 42 Main Street, Suite 4."
                    .to_owned(),
            )
        })
    });
    let invoker = Arc::new(SpokenAgentToolBridge::new(agent_handler));

    let mut config = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "codex",
        "openai",
        "Schedule a 30-minute intro call.",
    );
    config.vault = Some(vault);

    let handle = calls
        .start_duplex_call(
            Arc::clone(&duplex_sessions),
            config,
            invoker,
            Arc::clone(&sink) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .unwrap();
    assert_eq!(
        handle.input_sample_rate_hz(),
        OPENAI_REALTIME_SAMPLE_RATE_HZ
    );
    let mut events = handle.subscribe_events();

    // 1. Stream caller 16 kHz PCM16 audio and verify low-latency answer.
    let caller_pcm = pcm_tone(DEFAULT_CALL_SAMPLE_RATE_HZ, 100, 3_000);
    handle.feed_caller_pcm16(&caller_pcm).await.unwrap();

    let first_latency = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                DuplexCallEvent::FirstAudioEmitted { latency_ms } => return latency_ms,
                _ => continue,
            }
        }
    })
    .await
    .expect("first audio emitted promptly");
    assert!(
        first_latency < DEFAULT_DUPLEX_LATENCY_TARGET_MS,
        "first_latency={first_latency}ms exceeded target"
    );

    // 2. Supervising Call Agent injects mid-call guidance and verifies next speech reflects it.
    handle
        .inject_guidance(
            "Tell the caller Thursday at 3pm works and never mention Friday.",
            true,
        )
        .await
        .unwrap();

    let mut saw_guided_reply = false;
    let mut saw_tool_completed = false;
    let mut saw_barge_in = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(saw_guided_reply && saw_tool_completed && saw_barge_in) {
            match events.recv().await.unwrap() {
                DuplexCallEvent::Transcript(line)
                    if line.speaker == DuplexCallTranscriptSpeaker::VoiceModel
                        && line.text.contains("Thursday at 3pm") =>
                {
                    saw_guided_reply = true;
                }
                DuplexCallEvent::AgentToolCompleted {
                    call_id: tool_id,
                    reply,
                    ..
                } => {
                    assert_eq!(tool_id, "call-tool-1053");
                    assert!(reply.contains("42 Main Street"));
                    assert!(!reply.contains("```"));
                    saw_tool_completed = true;
                }
                DuplexCallEvent::BargeIn { count } if count >= 1 => {
                    saw_barge_in = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("guided reply, delegated tool, and barge-in observed");

    assert!(sink.total_bytes_written() > 0);
    assert!(sink.stop_count() >= 1);

    // 3. Hand over to the person: voice engine stops & slot frees, modem call stays active!
    let audit = handle.hand_over().await.unwrap();
    assert_eq!(audit.state, DuplexCallState::HandedOverToPerson);
    assert_eq!(audit.voice_mode, "duplex");
    assert_eq!(audit.voice_provider, "openai");
    assert_eq!(audit.guidance_applied_count, 1);
    assert_eq!(audit.delegated_questions_count, 1);
    assert!(audit.barge_in_count >= 1);
    assert!(audit.first_audio_latency_ms.unwrap() < DEFAULT_DUPLEX_LATENCY_TARGET_MS);
    assert_eq!(duplex_sessions.active_session_count(), 0);
    assert_eq!(
        calls.active_calls().len(),
        1,
        "hand_over must keep the modem call active for the person"
    );
    assert!(bridge.is_bridged(&incoming.id));
    assert_eq!(
        bridge.audio_use(&incoming.id),
        Some(CallAudioUse::KernelVoice)
    );

    // Verify wire frames: auth header, disclosure in initial session.update, guidance frames, cancel.
    {
        let headers = recorded.headers.lock().unwrap();
        assert!(headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == &format!("Bearer {SYNTHETIC_OPENAI_KEY}")));
        assert!(headers
            .iter()
            .any(|(k, v)| k == "openai-beta" && v == "realtime=v1"));
    }

    {
        let frames = received_frames.lock().unwrap();
        let first_update = frames
            .iter()
            .find(|f| f["type"] == "session.update")
            .expect("initial session.update sent");
        assert!(first_update["session"]["instructions"]
            .as_str()
            .unwrap()
            .contains(CALL_DISCLOSURE_INCOMING));
        assert!(frames.iter().any(|f| f["type"] == "response.cancel"));
    }

    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn row1053_gemini_live_full_duplex_call_guidance_and_hangup() {
    let temp = TestTempDir::new("row1053-gemini-call");
    let vault = setup_vault(temp.path(), true);
    store_key(&vault, "gemini", SYNTHETIC_GEMINI_KEY);

    let recorded = RecordedHandshake::default();
    let received_frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let handshake = recorded.clone();
    let frames_for_server = Arc::clone(&received_frames);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_hdr_async(stream, handshake)
            .await
            .unwrap();
        let (mut write, mut read) = ws.split();
        let mut answered_initial = false;

        while let Some(Ok(msg)) = read.next().await {
            let Message::Text(text) = msg else {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
                continue;
            };
            let frame: Value = serde_json::from_str(&text).unwrap();
            frames_for_server.lock().unwrap().push(frame.clone());

            if frame.get("setup").is_some() {
                write
                    .send(Message::Text(
                        json!({ "setupComplete": {} }).to_string().into(),
                    ))
                    .await
                    .unwrap();
            } else if frame.get("realtimeInput").is_some() && !answered_initial {
                answered_initial = true;
                let audio_24k = pcm_tone(24_000, 60, 4_000);
                let encoded = base64::engine::general_purpose::STANDARD.encode(&audio_24k);
                write
                    .send(Message::Text(
                        json!({
                            "serverContent": {
                                "inputTranscription": { "text": "Is Monday morning free?" },
                                "outputTranscription": { "text": "Let me check Monday for you." },
                                "modelTurn": {
                                    "parts": [{
                                        "inlineData": {
                                            "mimeType": "audio/pcm;rate=24000",
                                            "data": encoded
                                        }
                                    }]
                                },
                                "turnComplete": true
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
            } else if let Some(client_content) = frame.get("clientContent") {
                let directive = client_content["turns"][0]["parts"][0]["text"]
                    .as_str()
                    .unwrap_or("");
                let reply = if directive.contains("Monday morning") {
                    "Yes, Monday morning is confirmed."
                } else {
                    "Understood."
                };
                let audio_24k = pcm_tone(24_000, 40, 3_000);
                let encoded = base64::engine::general_purpose::STANDARD.encode(&audio_24k);
                write
                    .send(Message::Text(
                        json!({
                            "serverContent": {
                                "outputTranscription": { "text": reply },
                                "modelTurn": {
                                    "parts": [{
                                        "inlineData": {
                                            "mimeType": "audio/pcm;rate=24000",
                                            "data": encoded
                                        }
                                    }]
                                },
                                "turnComplete": true
                            }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                write
                    .send(Message::Text(
                        json!({
                            "serverContent": { "interrupted": true }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
            }
        }
    });

    let policy = CallPolicy {
        call_agent: Some(CallAgentChoice {
            provider: "antigravity".to_owned(),
            model: "gemini-2.5-pro".to_owned(),
            account_id: None,
            voice_engine: CallVoiceEngineMode::Duplex,
            duplex_provider: None,
            voice: Some("Puck".to_owned()),
            require_matching_agent_provider: true,
        }),
        ..CallPolicy::default()
    };
    let (calls, bridge, incoming) = setup_active_incoming_call(temp.path(), policy);
    calls
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .unwrap();

    let duplex_sessions = DuplexSessionManager::with_test_config(
        Arc::new(KernelVaultKeyResolver),
        Some(format!("ws://{addr}/gemini-live")),
        2,
        16,
    );
    let sink = Arc::new(BufferCallAudioSink::new());
    let agent_handler: AgentPromptHandler =
        Arc::new(|_| Box::pin(async { Ok("Monday 9am is free.".to_owned()) }));
    let invoker = Arc::new(SpokenAgentToolBridge::new(agent_handler));

    let mut config = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-gemini",
        "antigravity",
        "gemini",
        "Help the caller book an appointment.",
    );
    config.vault = Some(vault);

    let handle = calls
        .start_duplex_call(
            Arc::clone(&duplex_sessions),
            config,
            invoker,
            Arc::clone(&sink) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .unwrap();
    assert_eq!(
        handle.input_sample_rate_hz(),
        GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ
    );
    let mut events = handle.subscribe_events();

    let caller_pcm = pcm_tone(DEFAULT_CALL_SAMPLE_RATE_HZ, 100, 3_000);
    handle.feed_caller_pcm16(&caller_pcm).await.unwrap();

    let first_latency = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                DuplexCallEvent::FirstAudioEmitted { latency_ms } => return latency_ms,
                _ => continue,
            }
        }
    })
    .await
    .expect("Gemini Live first audio emitted");
    assert!(first_latency < DEFAULT_DUPLEX_LATENCY_TARGET_MS);

    handle
        .inject_guidance("Confirm the booking for Monday morning.", true)
        .await
        .unwrap();

    let mut saw_guided = false;
    let mut saw_barge_in = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(saw_guided && saw_barge_in) {
            match events.recv().await.unwrap() {
                DuplexCallEvent::Transcript(line)
                    if line.speaker == DuplexCallTranscriptSpeaker::VoiceModel
                        && line.text.contains("Monday morning is confirmed") =>
                {
                    saw_guided = true;
                }
                DuplexCallEvent::BargeIn { count } if count >= 1 => {
                    saw_barge_in = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("Gemini Live guided reply and barge-in observed");

    // Hang up completely: voice session closed AND modem call + bridge torn down!
    let audit = handle
        .hang_up(Some("Confirmed Monday morning appointment.".to_owned()))
        .await
        .unwrap();
    assert_eq!(audit.state, DuplexCallState::HungUp);
    assert_eq!(audit.voice_provider, "gemini");
    assert_eq!(
        audit.summary.as_deref(),
        Some("Confirmed Monday morning appointment.")
    );
    assert_eq!(audit.guidance_applied_count, 1);
    assert_eq!(duplex_sessions.active_session_count(), 0);
    assert!(
        calls.active_calls().is_empty(),
        "hang_up must terminate the modem call"
    );
    assert!(!bridge.is_bridged(&incoming.id));

    // Verify API key was sent in x-goog-api-key header, NEVER in URL query string.
    assert!(
        !recorded.uri.lock().unwrap().contains(SYNTHETIC_GEMINI_KEY),
        "Gemini API key must never appear in WebSocket URL"
    );
    assert!(recorded
        .headers
        .lock()
        .unwrap()
        .iter()
        .any(|(k, v)| k == "x-goog-api-key" && v == SYNTHETIC_GEMINI_KEY));

    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[tokio::test]
async fn row1053_duplex_call_refuses_locked_vault_missing_key_and_agent_mismatch() {
    let temp = TestTempDir::new("row1053-refusals");
    let locked_vault = setup_vault(temp.path(), false);

    let policy = CallPolicy {
        call_agent: Some(CallAgentChoice {
            provider: "codex".to_owned(),
            model: "gpt-5".to_owned(),
            account_id: None,
            voice_engine: CallVoiceEngineMode::Duplex,
            duplex_provider: None,
            voice: None,
            require_matching_agent_provider: true,
        }),
        ..CallPolicy::default()
    };
    let (calls, _bridge, incoming) = setup_active_incoming_call(temp.path(), policy);
    calls
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .unwrap();

    let duplex_sessions = DuplexSessionManager::new();
    let sink = Arc::new(BufferCallAudioSink::new());
    let invoker = Arc::new(SpokenAgentToolBridge::new(Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
    })));

    // 1. Locked Vault returns voice_vault_locked and leaks no secret.
    let mut cfg = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "codex",
        "openai",
        "Screen the call.",
    );
    cfg.vault = Some(locked_vault);
    let err = calls
        .start_duplex_call(
            Arc::clone(&duplex_sessions),
            cfg,
            Arc::clone(&invoker) as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
            Arc::clone(&sink) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .err()
        .expect("locked vault must fail");
    assert_eq!(error_code(&err), "voice_vault_locked");
    assert!(!err.to_string().contains(SYNTHETIC_PASSPHRASE));
    assert_eq!(duplex_sessions.active_session_count(), 0);

    // 2. Mismatched requested voice provider (codex policy + gemini request) refuses cleanly.
    let cfg_cross_provider = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "codex",
        "gemini",
        "Screen the call.",
    );
    let err = calls
        .start_duplex_call(
            Arc::clone(&duplex_sessions),
            cfg_cross_provider,
            Arc::clone(&invoker) as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
            Arc::clone(&sink) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .err()
        .expect("codex policy with gemini voice request must fail");
    assert_eq!(error_code(&err), "calls_duplex_agent_mismatch");
    assert_eq!(duplex_sessions.active_session_count(), 0);

    // 3. Mismatched call agent provider (claude + openai) refuses with calls_duplex_agent_mismatch.
    let mut mismatch_policy = calls.policy();
    mismatch_policy.call_agent = Some(CallAgentChoice {
        provider: "claude".to_owned(),
        model: "claude-sonnet".to_owned(),
        account_id: None,
        voice_engine: CallVoiceEngineMode::Duplex,
        duplex_provider: Some("openai".to_owned()),
        voice: None,
        require_matching_agent_provider: true,
    });
    calls.update_policy(mismatch_policy).unwrap();
    let cfg_mismatch = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "claude",
        "openai",
        "Screen the call.",
    );
    let err = calls
        .start_duplex_call(Arc::clone(&duplex_sessions), cfg_mismatch, invoker, sink)
        .await
        .err()
        .expect("mismatched agent provider must fail");
    assert_eq!(error_code(&err), "calls_duplex_agent_mismatch");
    assert_eq!(duplex_sessions.active_session_count(), 0);
}

struct FixedCascadeTranscriber(String);

impl CallTranscriber for FixedCascadeTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm_16khz_s16le: &'a [u8]) -> CallFuture<'a, String> {
        let text = self.0.clone();
        Box::pin(async move { Ok(text) })
    }
}

struct FixedCascadeResponder(String);

impl CallAgentResponder for FixedCascadeResponder {
    fn reply(&self, _turn: CallAgentTurn) -> CallFuture<'_, String> {
        let reply = self.0.clone();
        Box::pin(async move { Ok(reply) })
    }
}

struct FixedCascadeTts;

impl TtsEngine for FixedCascadeTts {
    fn synthesize(
        &self,
        _voice_dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        assert!(!text.is_empty());
        Ok(SynthesizedAudio {
            pcm: pcm_tone(DEFAULT_CALL_SAMPLE_RATE_HZ, 60, 4_000),
            sample_rate_hz: DEFAULT_CALL_SAMPLE_RATE_HZ,
        })
    }

    fn release(&self) {}
}

fn cascade_parts(dir: &Path, transcript: &str, reply: &str) -> CascadeCallParts {
    CascadeCallParts {
        transcriber: Arc::new(FixedCascadeTranscriber(transcript.to_owned())),
        responder: Arc::new(FixedCascadeResponder(reply.to_owned())),
        tts_engine: Arc::new(FixedCascadeTts),
        voice_dir: dir.join("voice"),
    }
}

async fn feed_utterance_and_expect_reply(
    session: &mut super::agent_loop::CallAgentSession,
) -> (String, String, usize) {
    let speech = pcm_tone(DEFAULT_CALL_SAMPLE_RATE_HZ, 20, 8_000);
    let silence = vec![0_u8; VAD_FRAME_BYTES];
    for _ in 0..(CALL_MIN_SPEECH_FRAMES + CALL_MIN_UTTERANCE_SPEECH_FRAMES) {
        session.feed_caller_frame(&speech, 1).await.unwrap();
    }
    for _ in 0..CALL_HANGOVER_FRAMES {
        if let CallLoopEvent::TurnCompleted {
            caller_transcript,
            spoken_reply,
            outbound_pcm_bytes,
            ..
        } = session.feed_caller_frame(&silence, 2).await.unwrap()
        {
            // The turn queues speech. The voice driver plays it one frame at a time.
            assert!(session.is_agent_speaking());
            assert_eq!(session.remaining_outbound_bytes(), outbound_pcm_bytes);
            while session.step_outbound_frame().unwrap() != OutboundFrameResult::Idle {}
            assert!(!session.is_agent_speaking());
            return (caller_transcript, spoken_reply, outbound_pcm_bytes);
        }
    }
    panic!("cascade fallback session did not complete a spoken turn");
}

#[tokio::test]
async fn row1053_auto_mode_falls_back_to_cascade_when_vault_key_missing_or_locked() {
    let temp = TestTempDir::new("row1053-auto-fallback");
    let unlocked_empty_vault = setup_vault(&temp.path().join("unlocked"), true);
    let locked_vault = setup_vault(&temp.path().join("locked"), false);

    let policy = CallPolicy {
        call_agent: Some(CallAgentChoice {
            provider: "codex".to_owned(),
            model: "gpt-5".to_owned(),
            account_id: None,
            voice_engine: CallVoiceEngineMode::Auto,
            duplex_provider: None,
            voice: None,
            require_matching_agent_provider: true,
        }),
        ..CallPolicy::default()
    };
    let (calls, _bridge, incoming) = setup_active_incoming_call(temp.path(), policy);
    calls
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .unwrap();

    let duplex_sessions = DuplexSessionManager::new();
    let invoker = Arc::new(SpokenAgentToolBridge::new(Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
    })));

    // 1. Auto mode with unlocked Vault and NO OpenAI key starts a working cascade CallAgentSession
    //    that answers real caller audio frames and writes spoken PCM to the call sink.
    let sink_missing = Arc::new(BufferCallAudioSink::new());
    let mut cfg = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "codex",
        "openai",
        "Screen the call.",
    );
    cfg.vault = Some(unlocked_empty_vault.clone());
    let started = calls
        .start_call_voice(
            Arc::clone(&duplex_sessions),
            cfg.clone(),
            Arc::clone(&invoker) as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
            cascade_parts(
                temp.path(),
                "Is Alex available?",
                "Alex is busy; can I take a message?",
            ),
            Arc::clone(&sink_missing) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .expect("Auto mode without duplex key must start cascade session");
    let StartedCallVoice::Cascade {
        mut session,
        fallback_reason,
    } = started
    else {
        panic!("expected Cascade fallback when duplex key is missing");
    };
    assert!(fallback_reason.is_some());
    assert_eq!(duplex_sessions.active_session_count(), 0);
    let (heard, spoken, bytes) = feed_utterance_and_expect_reply(&mut session).await;
    assert_eq!(heard, "Is Alex available?");
    assert_eq!(spoken, "Alex is busy; can I take a message?");
    assert!(bytes > 0);
    assert_eq!(sink_missing.total_bytes_written(), bytes);

    // 2. Auto mode with LOCKED Vault also starts a working cascade CallAgentSession and produces spoken output.
    let sink_locked = Arc::new(BufferCallAudioSink::new());
    let mut cfg_locked = cfg.clone();
    cfg_locked.vault = Some(locked_vault.clone());
    let started_locked = calls
        .start_call_voice(
            Arc::clone(&duplex_sessions),
            cfg_locked,
            Arc::clone(&invoker) as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
            cascade_parts(
                temp.path(),
                "Calling about delivery",
                "Please leave it at the front desk.",
            ),
            Arc::clone(&sink_locked) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .expect("Auto mode with locked Vault must start cascade session");
    let StartedCallVoice::Cascade {
        mut session,
        fallback_reason,
    } = started_locked
    else {
        panic!("expected Cascade fallback when Vault is locked");
    };
    assert!(fallback_reason.unwrap().contains("Vault"));
    assert_eq!(duplex_sessions.active_session_count(), 0);
    let (heard, spoken, bytes) = feed_utterance_and_expect_reply(&mut session).await;
    assert_eq!(heard, "Calling about delivery");
    assert_eq!(spoken, "Please leave it at the front desk.");
    assert!(bytes > 0);
    assert_eq!(sink_locked.total_bytes_written(), bytes);

    // `start_duplex_call` has no cascade engine to start, so Auto's fallback stays a refusal there.
    for vault in [unlocked_empty_vault.clone(), locked_vault.clone()] {
        let mut duplex_only = cfg.clone();
        duplex_only.vault = Some(vault);
        let err = calls
            .start_duplex_call(
                Arc::clone(&duplex_sessions),
                duplex_only,
                Arc::clone(&invoker)
                    as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
                Arc::new(BufferCallAudioSink::new()),
            )
            .await
            .err()
            .expect("the duplex-only entry point must refuse Auto's cascade fallback");
        assert_eq!(error_code(&err), "calls_duplex_not_selected");
        assert_eq!(duplex_sessions.active_session_count(), 0);
    }

    // 3. Explicit Duplex mode preserves actionable refusals (`voice_no_key` and `voice_vault_locked`).
    let mut explicit_policy = calls.policy();
    explicit_policy.call_agent.as_mut().unwrap().voice_engine = CallVoiceEngineMode::Duplex;
    calls.update_policy(explicit_policy).unwrap();

    cfg.vault = Some(unlocked_empty_vault);
    let err = calls
        .start_call_voice(
            Arc::clone(&duplex_sessions),
            cfg.clone(),
            Arc::clone(&invoker) as Arc<dyn crate::voice_capabilities::duplex::AgentToolInvoker>,
            cascade_parts(temp.path(), "unused", "unused"),
            Arc::new(BufferCallAudioSink::new()),
        )
        .await
        .err()
        .expect("Explicit Duplex without key must refuse with voice_no_key");
    assert_eq!(error_code(&err), "voice_no_key");

    cfg.vault = Some(locked_vault);
    let err = calls
        .start_call_voice(
            Arc::clone(&duplex_sessions),
            cfg,
            invoker,
            cascade_parts(temp.path(), "unused", "unused"),
            Arc::new(BufferCallAudioSink::new()),
        )
        .await
        .err()
        .expect("Explicit Duplex with locked Vault must refuse with voice_vault_locked");
    assert_eq!(error_code(&err), "voice_vault_locked");
}

#[tokio::test]
async fn row1053_provider_disconnect_tears_down_modem_call_so_no_unattended_call_survives() {
    let temp = TestTempDir::new("row1053-disconnect-hangup");
    let vault = setup_vault(temp.path(), true);
    store_key(&vault, "openai", SYNTHETIC_OPENAI_KEY);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut write, mut read) = ws.split();
        if let Some(Ok(Message::Text(_))) = read.next().await {
            write
                .send(Message::Text(
                    json!({
                        "type": "error",
                        "error": {
                            "code": "server_error",
                            "message": "upstream voice provider disconnected"
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            let _ = write.close().await;
        }
    });

    let policy = CallPolicy {
        call_agent: Some(CallAgentChoice {
            provider: "codex".to_owned(),
            model: "gpt-5".to_owned(),
            account_id: None,
            voice_engine: CallVoiceEngineMode::Duplex,
            duplex_provider: None,
            voice: None,
            require_matching_agent_provider: true,
        }),
        ..CallPolicy::default()
    };
    let (calls, bridge, incoming) = setup_active_incoming_call(temp.path(), policy);
    calls
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .unwrap();

    let duplex_sessions = DuplexSessionManager::with_test_config(
        Arc::new(KernelVaultKeyResolver),
        Some(format!("ws://{addr}/v1/realtime")),
        2,
        16,
    );
    let sink = Arc::new(BufferCallAudioSink::new());
    let invoker = Arc::new(SpokenAgentToolBridge::new(Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
    })));

    let mut config = DuplexCallConfig::new(
        &incoming,
        OWNER_ID,
        "phone-room",
        "call-agent-1",
        "codex",
        "openai",
        "Screen the call.",
    );
    config.vault = Some(vault);

    let handle = calls
        .start_duplex_call(
            Arc::clone(&duplex_sessions),
            config,
            invoker,
            Arc::clone(&sink) as Arc<dyn super::agent_loop::CallAudioSink>,
        )
        .await
        .unwrap();
    let mut events = handle.subscribe_events();

    let final_state = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                DuplexCallEvent::StateChanged(state) => return state,
                _ => continue,
            }
        }
    })
    .await
    .expect("VoiceStopped state change emitted on provider disconnect");

    assert!(
        matches!(final_state, DuplexCallState::VoiceStopped { .. }),
        "expected VoiceStopped, got {final_state:?}"
    );
    assert!(sink.stop_count() >= 1);
    assert_eq!(duplex_sessions.active_session_count(), 0);
    assert!(
        calls.active_calls().is_empty(),
        "unexpected provider disconnect must hang up the modem call rather than stranding it"
    );
    assert!(!bridge.is_bridged(&incoming.id));

    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
}

#[test]
fn phone_policy_keeps_default_account_and_duplex_settings_on_the_wire() {
    let choice = json!({
        "provider": "codex",
        "model": "gpt-5",
        "account_id": null,
        "voice_engine": "duplex",
        "duplex_provider": "openai",
        "voice": "verse",
        "require_matching_agent_provider": false
    });
    let parsed: CallAgentChoice = serde_json::from_value(choice.clone()).unwrap();
    let policy = CallPolicy {
        call_agent: Some(parsed.validate_and_normalize().unwrap()),
        ..CallPolicy::default()
    };
    assert_eq!(serde_json::to_value(policy).unwrap()["call_agent"], choice);
}
