use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use chariox_app_package::v2::{Build, ManifestV2, RequiredFeature, RuntimeEngineV2, RuntimeV2};
use chariox_app_package::{Capabilities, Limits, Publisher, Ui, VoiceCapability};
use chariox_app_runtime::installation::activation::AuthoritySet;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::duplex::{
    AgentToolInvoker, BoxFuture, DuplexAction, DuplexEvent, DuplexFrontTransport, DuplexSession,
    DuplexToolCall, OpenAiRealtimeCodec, OpenAiRealtimeTransport, DUPLEX_AGENT_TOOL_NAME,
    OPENAI_REALTIME_SAMPLE_RATE_HZ,
};
use super::{
    app_voice_setup_plan, app_voice_setup_plan_with_available, providers_matching_capabilities,
    voice_capabilities_for_agent_provider,
};
use crate::error::DaemonError;

struct MockDuplexTransport {
    incoming: VecDeque<DuplexEvent>,
    sent_audio: Vec<Vec<u8>>,
    sent_tool_results: Vec<(String, String)>,
    cancel_count: usize,
    closed: bool,
}

impl MockDuplexTransport {
    fn new(events: Vec<DuplexEvent>) -> Self {
        Self {
            incoming: events.into(),
            sent_audio: Vec::new(),
            sent_tool_results: Vec::new(),
            cancel_count: 0,
            closed: false,
        }
    }
}

impl DuplexFrontTransport for MockDuplexTransport {
    fn send_user_audio<'a>(&'a mut self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.sent_audio.push(pcm.to_vec());
        Box::pin(async { Ok(()) })
    }

    fn send_tool_result<'a>(
        &'a mut self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.sent_tool_results
            .push((call_id.to_owned(), output.to_owned()));
        Box::pin(async { Ok(()) })
    }

    fn cancel_response<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.cancel_count += 1;
        Box::pin(async { Ok(()) })
    }

    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>> {
        let next = self.incoming.pop_front();
        Box::pin(async move { Ok(next) })
    }

    fn close<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.closed = true;
        Box::pin(async { Ok(()) })
    }
}

struct RecordingAgentInvoker {
    calls: Mutex<Vec<(String, String, String)>>,
    reply: String,
}

impl AgentToolInvoker for RecordingAgentInvoker {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        self.calls.lock().unwrap().push((
            session_id.to_owned(),
            agent_id.to_owned(),
            prompt.to_owned(),
        ));
        let reply = self.reply.clone();
        Box::pin(async move { Ok(reply) })
    }
}

fn manifest_with_voice(voice: Vec<VoiceCapability>, features: Vec<RequiredFeature>) -> ManifestV2 {
    ManifestV2 {
        schema: chariox_app_package::v2::APP_SCHEMA_V2.into(),
        app_id: "com.example.voice-assistant".into(),
        version: "0.1.0".into(),
        display_name: Some("Voice Assistant".into()),
        icon: None,
        publisher: Publisher {
            id: "example".into(),
            key_id: "key-1".into(),
            name: "Example".into(),
        },
        app_contract_version: 2,
        resource_policy: "default".into(),
        world: chariox_app_package::v2::APP_WORLD_1_1.into(),
        required_features: features,
        idempotent_tools: Vec::new(),
        runtime: RuntimeV2 {
            engine: RuntimeEngineV2::Wasm,
            component: "runtime/app.wasm".into(),
        },
        build: Build {
            language: "rust".into(),
            toolchain: "rustc 1.88".into(),
            sdk_version: "0.8.0".into(),
        },
        ui: Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
        },
        tools: None,
        events: None,
        actions: None,
        ui_actions: None,
        capabilities: Capabilities {
            voice,
            ..Capabilities::default()
        },
        migrations: None,
    }
}

#[test]
fn app_manifest_declaring_duplex_requires_voice_feature_and_authority_atom() {
    let missing_feature = manifest_with_voice(
        vec![VoiceCapability::Duplex],
        vec![RequiredFeature::WasmComponent],
    );
    assert!(missing_feature.validate(&Limits::default()).is_err());

    let mut valid_features = vec![RequiredFeature::WasmComponent, RequiredFeature::Voice];
    valid_features.sort_unstable();
    let valid = manifest_with_voice(vec![VoiceCapability::Duplex], valid_features);
    valid.validate(&Limits::default()).unwrap();

    let authority = AuthoritySet::of(&valid.capabilities, &[]);
    let without_voice = AuthoritySet::of(&Capabilities::default(), &[]);
    assert_ne!(authority, without_voice);
    let serialized = serde_json::to_string(&authority).unwrap();
    assert!(serialized.contains("voice:duplex"));
}

#[test]
fn setup_filters_to_only_providers_matching_declared_voice_capabilities() {
    let duplex_caps = Capabilities {
        voice: vec![VoiceCapability::Duplex],
        ..Capabilities::default()
    };
    let plan = app_voice_setup_plan(&duplex_caps);
    assert!(plan.setup_available);
    assert_eq!(
        plan.matching_provider_ids,
        vec!["openai", "elevenlabs", "gemini"]
    );
    assert!(!plan
        .matching_provider_ids
        .iter()
        .any(|id| id.starts_with("local-")));

    // When only local-whisper and local-piper are configured, a duplex App has no eligible provider.
    let unavailable = app_voice_setup_plan_with_available(
        &[VoiceCapability::Duplex],
        Some(&["local-whisper", "local-piper"]),
    );
    assert!(!unavailable.setup_available);
    assert!(unavailable.matching_provider_ids.is_empty());

    // Listen + Speak filters to providers that support both.
    let both: Vec<&str> =
        providers_matching_capabilities(&[VoiceCapability::Listen, VoiceCapability::Speak])
            .into_iter()
            .map(|provider| provider.id)
            .collect();
    assert_eq!(both, vec!["openai", "elevenlabs"]);

    assert!(voice_capabilities_for_agent_provider("codex").contains(&VoiceCapability::Duplex));
    assert!(voice_capabilities_for_agent_provider("antigravity").contains(&VoiceCapability::Duplex));
    assert!(voice_capabilities_for_agent_provider("claude").is_empty());
}

#[test]
fn duplex_voice_front_calls_chariox_agent_as_tool_and_handles_barge_in() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let invoker = Arc::new(RecordingAgentInvoker {
            calls: Mutex::new(Vec::new()),
            reply: "All 42 tests passed cleanly.".into(),
        });
        let transport = MockDuplexTransport::new(vec![
            DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "call-1".into(),
                name: DUPLEX_AGENT_TOOL_NAME.into(),
                arguments_json: r#"{"prompt":"Did the unit tests pass?"}"#.into(),
            }),
            DuplexEvent::AudioDelta {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            },
            DuplexEvent::BargeIn,
            DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "call-2".into(),
                name: "unauthorized_shell".into(),
                arguments_json: "{}".into(),
            }),
        ]);
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker.clone());

        session.send_user_audio(&[9, 8, 7, 6]).await.unwrap();

        let action1 = session.step().await.unwrap().unwrap();
        assert_eq!(
            action1,
            DuplexAction::AgentToolCompleted {
                call_id: "call-1".into(),
                prompt: "Did the unit tests pass?".into(),
                reply: "All 42 tests passed cleanly.".into(),
            }
        );
        assert_eq!(
            invoker.calls.lock().unwrap().as_slice(),
            &[(
                "room-1".to_owned(),
                "agent-1".to_owned(),
                "Did the unit tests pass?".to_owned()
            )]
        );

        let action2 = session.step().await.unwrap().unwrap();
        assert_eq!(
            action2,
            DuplexAction::PlayAudio {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            }
        );

        let action3 = session.step().await.unwrap().unwrap();
        assert_eq!(action3, DuplexAction::StopPlayback);
        assert!(session.is_interrupted());

        let action4 = session.step().await.unwrap().unwrap();
        match action4 {
            DuplexAction::AgentToolCompleted { call_id, reply, .. } => {
                assert_eq!(call_id, "call-2");
                assert!(reply.contains("unavailable"));
            }
            other => panic!("expected refused tool result, got {other:?}"),
        }

        session.close().await.unwrap();
    });
}

#[test]
fn openai_realtime_codec_serializes_tool_and_parses_events() {
    let update = OpenAiRealtimeCodec::session_update_frame("alloy", "Be concise.");
    let parsed: serde_json::Value = serde_json::from_str(&update).unwrap();
    assert_eq!(parsed["type"], "session.update");
    assert_eq!(
        parsed["session"]["tools"][0]["name"],
        DUPLEX_AGENT_TOOL_NAME
    );

    let audio_event = OpenAiRealtimeCodec::parse_server_frame(
        r#"{"type":"response.audio.delta","delta":"AQIDBA=="}"#,
    );
    assert_eq!(
        audio_event,
        Some(DuplexEvent::AudioDelta {
            pcm: vec![1, 2, 3, 4],
            sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
        })
    );

    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(r#"{"type":"input_audio_buffer.speech_started"}"#),
        Some(DuplexEvent::BargeIn)
    );

    let call_event = OpenAiRealtimeCodec::parse_server_frame(
        r#"{"type":"response.function_call_arguments.done","call_id":"fc_1","name":"ask_chariox_agent","arguments":"{\"prompt\":\"hi\"}"}"#,
    );
    assert_eq!(
        call_event,
        Some(DuplexEvent::ToolCall(DuplexToolCall {
            call_id: "fc_1".into(),
            name: DUPLEX_AGENT_TOOL_NAME.into(),
            arguments_json: r#"{"prompt":"hi"}"#.into(),
        }))
    );
}

async fn next_ws_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    while let Some(frame) = ws.next().await {
        match frame.expect("valid websocket frame") {
            Message::Text(text) => {
                return serde_json::from_str(text.as_str()).expect("valid JSON websocket frame");
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected websocket frame from duplex client: {other:?}"),
        }
    }
    panic!("websocket closed before expected client frame");
}

#[tokio::test]
async fn vo_07_real_loopback_websocket_duplex_front_calls_agent_and_barges_in() {
    let total_start = Instant::now();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let server_audio_pcm: Vec<u8> = vec![0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
    let expected_pcm = server_audio_pcm.clone();

    let server = tokio::spawn(async move {
        let (stream, _peer) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

        // 1. Client must register the ask_chariox_agent tool via session.update on connect.
        let session_update = next_ws_json(&mut ws).await;
        assert_eq!(session_update["type"], "session.update");
        assert_eq!(
            session_update["session"]["tools"][0]["name"],
            DUPLEX_AGENT_TOOL_NAME
        );
        assert_eq!(
            session_update["session"]["turn_detection"]["type"],
            "server_vad"
        );

        // 2. Server invokes ask_chariox_agent over the real WebSocket.
        let tool_call_start = Instant::now();
        let tool_call_frame = json!({
            "type": "response.function_call_arguments.done",
            "call_id": "fc_vo07_1",
            "name": DUPLEX_AGENT_TOOL_NAME,
            "arguments": r#"{"prompt":"check build status"}"#,
        });
        ws.send(Message::Text(tool_call_frame.to_string().into()))
            .await
            .unwrap();

        // 3. Client must return conversation.item.create + response.create with agent reply.
        let item_create = next_ws_json(&mut ws).await;
        assert_eq!(item_create["type"], "conversation.item.create");
        assert_eq!(item_create["item"]["type"], "function_call_output");
        assert_eq!(item_create["item"]["call_id"], "fc_vo07_1");
        assert_eq!(item_create["item"]["output"], "Build passed with 0 errors.");

        let response_create = next_ws_json(&mut ws).await;
        assert_eq!(response_create["type"], "response.create");
        let tool_roundtrip_us = tool_call_start.elapsed().as_micros();

        // 4. Server streams PCM audio delta, then signals user speech barge-in.
        let encoded_pcm = base64::engine::general_purpose::STANDARD.encode(&server_audio_pcm);
        let audio_frame = json!({
            "type": "response.audio.delta",
            "delta": encoded_pcm,
        });
        ws.send(Message::Text(audio_frame.to_string().into()))
            .await
            .unwrap();

        let barge_in_start = Instant::now();
        let speech_started = json!({
            "type": "input_audio_buffer.speech_started",
        });
        ws.send(Message::Text(speech_started.to_string().into()))
            .await
            .unwrap();

        // 5. Client must send response.cancel over the real WebSocket on barge-in.
        let cancel_frame = next_ws_json(&mut ws).await;
        assert_eq!(cancel_frame["type"], "response.cancel");
        let barge_in_cancel_us = barge_in_start.elapsed().as_micros();

        (tool_roundtrip_us, barge_in_cancel_us)
    });

    let invoker = Arc::new(RecordingAgentInvoker {
        calls: Mutex::new(Vec::new()),
        reply: "Build passed with 0 errors.".into(),
    });
    let connect_start = Instant::now();
    let transport = OpenAiRealtimeTransport::connect_url(
        &ws_url,
        "test-loopback-key",
        "alloy",
        "Be concise and direct.",
    )
    .await
    .unwrap();
    let connect_us = connect_start.elapsed().as_micros();
    let mut session = DuplexSession::new("room-vo07", "agent-vo07", transport, invoker.clone());

    let tool_action = session.step().await.unwrap().unwrap();
    assert_eq!(
        tool_action,
        DuplexAction::AgentToolCompleted {
            call_id: "fc_vo07_1".into(),
            prompt: "check build status".into(),
            reply: "Build passed with 0 errors.".into(),
        }
    );
    assert_eq!(
        invoker.calls.lock().unwrap().as_slice(),
        &[(
            "room-vo07".to_owned(),
            "agent-vo07".to_owned(),
            "check build status".to_owned()
        )]
    );

    let audio_action = session.step().await.unwrap().unwrap();
    assert_eq!(
        audio_action,
        DuplexAction::PlayAudio {
            pcm: expected_pcm,
            sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
        }
    );
    assert!(!session.is_interrupted());

    let barge_in_action = session.step().await.unwrap().unwrap();
    assert_eq!(barge_in_action, DuplexAction::StopPlayback);
    assert!(session.is_interrupted());

    session.close().await.unwrap();
    let (tool_roundtrip_us, barge_in_cancel_us) = server.await.unwrap();
    let total_us = total_start.elapsed().as_micros();
    println!(
        "VO-07 loopback WebSocket: addr={addr} connect_us={connect_us} tool_roundtrip_us={tool_roundtrip_us} barge_in_cancel_us={barge_in_cancel_us} total_us={total_us}"
    );
}
