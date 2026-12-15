use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chariox_app_package::v2::{Build, ManifestV2, RequiredFeature, RuntimeV2};
use chariox_app_package::{Capabilities, Limits, Publisher, Ui, VoiceCapability};
use chariox_app_runtime::installation::activation::AuthoritySet;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message;

use super::duplex::{
    AgentToolInvoker, BoxFuture, DuplexAction, DuplexEvent, DuplexFrontTransport,
    DuplexFrontUplink, DuplexGuidance, DuplexSession, DuplexToolCall, DuplexUplink,
    OpenAiRealtimeCodec, OpenAiRealtimeTransport, DUPLEX_AGENT_TOOL_NAME,
    OPENAI_REALTIME_SAMPLE_RATE_HZ,
};
use super::gemini_live::{
    GeminiLiveCodec, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ,
};
use super::{
    app_voice_setup_plan, app_voice_setup_plan_with_available, providers_matching_capabilities,
    voice_capabilities_for_agent_provider,
};
use crate::error::DaemonError;

#[derive(Default)]
struct MockUplinkState {
    sent_audio: Mutex<Vec<Vec<u8>>>,
    sent_guidance: Mutex<Vec<DuplexGuidance>>,
    sent_tool_results: Mutex<Vec<(String, String)>>,
    cancel_count: AtomicUsize,
    closed: AtomicBool,
}

impl DuplexFrontUplink for MockUplinkState {
    fn send_user_audio<'a>(&'a self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.sent_audio.lock().unwrap().push(pcm.to_vec());
        Box::pin(async { Ok(()) })
    }

    fn send_guidance<'a>(
        &'a self,
        guidance: &'a DuplexGuidance,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.sent_guidance.lock().unwrap().push(guidance.clone());
        Box::pin(async { Ok(()) })
    }

    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.sent_tool_results
            .lock()
            .unwrap()
            .push((call_id.to_owned(), output.to_owned()));
        Box::pin(async { Ok(()) })
    }

    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.cancel_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.closed.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct MockDuplexTransport {
    incoming: mpsc::UnboundedReceiver<DuplexEvent>,
    uplink: Arc<MockUplinkState>,
}

impl MockDuplexTransport {
    fn channel() -> (
        Self,
        mpsc::UnboundedSender<DuplexEvent>,
        Arc<MockUplinkState>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let uplink = Arc::new(MockUplinkState::default());
        (
            Self {
                incoming: rx,
                uplink: Arc::clone(&uplink),
            },
            tx,
            uplink,
        )
    }
}

impl DuplexFrontTransport for MockDuplexTransport {
    fn uplink(&self) -> DuplexUplink {
        DuplexUplink::new(Arc::clone(&self.uplink) as Arc<dyn DuplexFrontUplink>)
    }

    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>> {
        Box::pin(async move { Ok(self.incoming.recv().await) })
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

struct GatedAgentInvoker {
    started: Arc<Notify>,
    release: Arc<Notify>,
    reply: String,
}

impl AgentToolInvoker for GatedAgentInvoker {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let reply = self.reply.clone();
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(reply)
        })
    }
}

struct FailingAgentInvoker {
    message: String,
}

impl AgentToolInvoker for FailingAgentInvoker {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let message = self.message.clone();
        Box::pin(async move { Err(DaemonError::ProviderRefusal { message }) })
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
        world: Some(chariox_app_package::v2::APP_WORLD_1_1.into()),
        broker_contract: None,
        required_features: features,
        idempotent_tools: Vec::new(),
        runtime: RuntimeV2::Wasm {
            component: "runtime/app.wasm".into(),
        },
        build: Build {
            language: "rust".into(),
            toolchain: "rustc 1.88".into(),
            sdk_version: "0.8.0".into(),
        },
        ui: Some(Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            window_mode: None,
            links: Vec::new(),
        }),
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
    let empty_plan = app_voice_setup_plan(&Capabilities::default());
    assert!(empty_plan.setup_available);
    assert!(empty_plan.required.is_empty());
    assert!(empty_plan.matching_provider_ids.is_empty());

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
        let (transport, events_tx, uplink_state) = MockDuplexTransport::channel();
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker.clone());

        session.send_user_audio(&[9, 8, 7, 6]).await.unwrap();
        assert_eq!(
            uplink_state.sent_audio.lock().unwrap().as_slice(),
            &[vec![9, 8, 7, 6]]
        );

        events_tx
            .send(DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "call-1".into(),
                name: DUPLEX_AGENT_TOOL_NAME.into(),
                arguments_json: r#"{"prompt":"Did the unit tests pass?"}"#.into(),
            }))
            .unwrap();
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

        events_tx
            .send(DuplexEvent::AudioDelta {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            })
            .unwrap();
        let action2 = session.step().await.unwrap().unwrap();
        assert_eq!(
            action2,
            DuplexAction::PlayAudio {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            }
        );
        assert!(session.is_response_active());

        events_tx.send(DuplexEvent::BargeIn).unwrap();
        let action3 = session.step().await.unwrap().unwrap();
        assert_eq!(action3, DuplexAction::StopPlayback);
        assert!(session.is_interrupted());
        assert!(!session.is_response_active());
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 1);

        events_tx
            .send(DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "call-2".into(),
                name: "unauthorized_shell".into(),
                arguments_json: "{}".into(),
            }))
            .unwrap();
        let action4 = session.step().await.unwrap().unwrap();
        match action4 {
            DuplexAction::AgentToolCompleted { call_id, reply, .. } => {
                assert_eq!(call_id, "call-2");
                assert!(reply.contains("unavailable"));
            }
            other => panic!("expected refused tool result, got {other:?}"),
        }

        session.close().await.unwrap();
        assert!(uplink_state.closed.load(Ordering::SeqCst));
    });
}

#[test]
fn speech_started_only_cancels_when_response_is_active_and_recoverable_error_keeps_session_open() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let invoker = Arc::new(RecordingAgentInvoker {
            calls: Mutex::new(Vec::new()),
            reply: "ok".into(),
        });
        let (transport, events_tx, uplink_state) = MockDuplexTransport::channel();
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker);

        // 1. User's first turn (idle): speech_started must send 0 response.cancel frames.
        events_tx.send(DuplexEvent::BargeIn).unwrap();
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::StopPlayback)
        );
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 0);
        assert!(!session.is_response_active());

        // 2. Response finishes, then user speaks again: still 0 response.cancel frames.
        events_tx.send(DuplexEvent::ResponseStarted).unwrap();
        events_tx.send(DuplexEvent::ResponseFinished).unwrap();
        events_tx.send(DuplexEvent::BargeIn).unwrap();
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::StopPlayback)
        );
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 0);
        assert!(!session.is_response_active());

        // 3. Recoverable race error keeps session open for subsequent frames.
        let recoverable = OpenAiRealtimeCodec::parse_server_frame(
            r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"Cancellation failed: no active response found"}}"#,
        )
        .unwrap();
        assert!(matches!(recoverable, DuplexEvent::RecoverableError { .. }));
        events_tx.send(recoverable).unwrap();
        events_tx.send(DuplexEvent::ResponseStarted).unwrap();
        events_tx.send(DuplexEvent::BargeIn).unwrap();

        // 4. speech_started while response IS active sends exactly one cancel_response and clears response_active.
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::StopPlayback)
        );
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 1);
        assert!(!session.is_response_active());
        assert!(session.is_interrupted());

        // 5. A second speech_started immediately after does not cancel again.
        events_tx.send(DuplexEvent::BargeIn).unwrap();
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::StopPlayback)
        );
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 1);

        // 6. Stale post-barge-in AudioDelta is dropped while interrupted until ResponseStarted.
        events_tx
            .send(DuplexEvent::AudioDelta {
                pcm: vec![9, 9, 9, 9],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            })
            .unwrap();
        events_tx.send(DuplexEvent::ResponseStarted).unwrap();
        events_tx
            .send(DuplexEvent::AudioDelta {
                pcm: vec![5, 6, 7, 8],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            })
            .unwrap();
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::PlayAudio {
                pcm: vec![5, 6, 7, 8],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            })
        );
        assert!(session.is_response_active());
        assert!(!session.is_interrupted());
    });
}

#[test]
fn concurrent_uplink_audio_succeeds_while_step_awaits_downlink() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let invoker = Arc::new(RecordingAgentInvoker {
            calls: Mutex::new(Vec::new()),
            reply: "ok".into(),
        });
        let (transport, events_tx, uplink_state) = MockDuplexTransport::channel();
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker);
        let uplink = session.uplink();

        let step_task = tokio::spawn(async move {
            let action = session.step().await.unwrap();
            (session, action)
        });

        // Give step_task a chance to enter transport.next_event().await.
        tokio::task::yield_now().await;
        uplink.send_user_audio(&[11, 22, 33, 44]).await.unwrap();
        assert_eq!(
            uplink_state.sent_audio.lock().unwrap().as_slice(),
            &[vec![11, 22, 33, 44]]
        );

        events_tx
            .send(DuplexEvent::TranscriptDelta {
                role: "user".into(),
                text: "hello".into(),
            })
            .unwrap();
        let (_session, action) = tokio::time::timeout(Duration::from_secs(2), step_task)
            .await
            .expect("step should finish once downlink event arrives")
            .unwrap();
        assert_eq!(
            action,
            Some(DuplexAction::Transcript {
                role: "user".into(),
                text: "hello".into(),
            })
        );
    });
}

#[test]
fn slow_agent_invoker_does_not_block_barge_in_or_other_downlink_events() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let invoker = Arc::new(GatedAgentInvoker {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            reply: "Slow agent finished.".into(),
        });
        let (transport, events_tx, uplink_state) = MockDuplexTransport::channel();
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker);

        events_tx.send(DuplexEvent::ResponseStarted).unwrap();
        events_tx
            .send(DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "slow-1".into(),
                name: DUPLEX_AGENT_TOOL_NAME.into(),
                arguments_json: r#"{"prompt":"Run the full test suite"}"#.into(),
            }))
            .unwrap();
        events_tx.send(DuplexEvent::BargeIn).unwrap();

        // BargeIn must be processed immediately even while the agent turn is blocked on `release`.
        let action = tokio::time::timeout(Duration::from_secs(2), session.step())
            .await
            .expect("step must not block on slow agent invoker")
            .unwrap();
        assert_eq!(action, Some(DuplexAction::StopPlayback));
        assert_eq!(uplink_state.cancel_count.load(Ordering::SeqCst), 1);

        // Wait until the background task is definitely running, then release it.
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("background agent task should have started");
        release.notify_one();

        let completed = tokio::time::timeout(Duration::from_secs(2), session.step())
            .await
            .expect("completed tool result should arrive once released")
            .unwrap();
        assert_eq!(
            completed,
            Some(DuplexAction::AgentToolCompleted {
                call_id: "slow-1".into(),
                prompt: "Run the full test suite".into(),
                reply: "Slow agent finished.".into(),
            })
        );
        assert_eq!(
            uplink_state.sent_tool_results.lock().unwrap().as_slice(),
            &[("slow-1".to_owned(), "Slow agent finished.".to_owned())]
        );
    });
}

#[test]
fn malformed_tool_json_and_failing_invoker_send_error_output_without_stranding_call() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let invoker = Arc::new(FailingAgentInvoker {
            message: "Agent worker is temporarily busy.".into(),
        });
        let (transport, events_tx, uplink_state) = MockDuplexTransport::channel();
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker);

        // 1. Malformed JSON arguments: must send error function_call_output and keep session open.
        events_tx
            .send(DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "bad-json".into(),
                name: DUPLEX_AGENT_TOOL_NAME.into(),
                arguments_json: "{not valid json".into(),
            }))
            .unwrap();
        let action1 = session.step().await.unwrap().unwrap();
        match action1 {
            DuplexAction::AgentToolCompleted { call_id, reply, .. } => {
                assert_eq!(call_id, "bad-json");
                let parsed: serde_json::Value = serde_json::from_str(&reply).unwrap();
                assert!(parsed["error"].as_str().is_some_and(|s| !s.is_empty()));
            }
            other => panic!("expected error tool completion, got {other:?}"),
        }

        // 2. Failing invoker: must also send error function_call_output for call_id and keep session open.
        events_tx
            .send(DuplexEvent::ToolCall(DuplexToolCall {
                call_id: "failed-run".into(),
                name: DUPLEX_AGENT_TOOL_NAME.into(),
                arguments_json: r#"{"prompt":"Check deployment status"}"#.into(),
            }))
            .unwrap();
        let action2 = session.step().await.unwrap().unwrap();
        match action2 {
            DuplexAction::AgentToolCompleted {
                call_id,
                prompt,
                reply,
            } => {
                assert_eq!(call_id, "failed-run");
                assert_eq!(prompt, "Check deployment status");
                let parsed: serde_json::Value = serde_json::from_str(&reply).unwrap();
                assert_eq!(parsed["error"], "Agent worker is temporarily busy.");
            }
            other => panic!("expected error tool completion, got {other:?}"),
        }

        // Verify both tool calls were sent back over uplink (never stranded).
        let sent = uplink_state.sent_tool_results.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, "bad-json");
        assert_eq!(sent[1].0, "failed-run");

        // Session is still healthy for subsequent events.
        events_tx
            .send(DuplexEvent::TranscriptDelta {
                role: "assistant".into(),
                text: "Let me try again.".into(),
            })
            .unwrap();
        assert_eq!(
            session.step().await.unwrap(),
            Some(DuplexAction::Transcript {
                role: "assistant".into(),
                text: "Let me try again.".into(),
            })
        );
    });
}

#[test]
fn openai_realtime_codec_serializes_tool_and_parses_events() {
    let update = OpenAiRealtimeCodec::session_update_frame("alloy", "Be concise.");
    let parsed: serde_json::Value = serde_json::from_str(&update).unwrap();
    assert_eq!(parsed["type"], "session.update");
    assert_eq!(
        parsed["session"]["input_audio_transcription"]["model"],
        "gpt-4o-mini-transcribe"
    );
    assert_eq!(
        parsed["session"]["tools"][0]["name"],
        DUPLEX_AGENT_TOOL_NAME
    );

    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(r#"{"type":"response.created"}"#),
        Some(DuplexEvent::ResponseStarted)
    );
    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(r#"{"type":"response.done"}"#),
        Some(DuplexEvent::ResponseFinished)
    );
    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(r#"{"type":"response.cancelled"}"#),
        Some(DuplexEvent::ResponseFinished)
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

    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(
            r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"no active response"}}"#
        ),
        Some(DuplexEvent::RecoverableError {
            code: "response_cancel_not_active".into(),
            message: "no active response".into(),
        })
    );
    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(
            r#"{"type":"error","error":{"code":"conversation_already_has_active_response","message":"busy"}}"#
        ),
        Some(DuplexEvent::RecoverableError {
            code: "conversation_already_has_active_response".into(),
            message: "busy".into(),
        })
    );
    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(
            r#"{"type":"error","error":{"code":"invalid_request_error","message":"bad session"}}"#
        ),
        Some(DuplexEvent::SessionClosed {
            reason: Some("bad session".into()),
        })
    );
}

#[test]
fn openai_realtime_transport_supports_concurrent_uplink_downlink_and_ping_pong() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

            // First frame must be session.update with input_audio_transcription.
            let first = ws.next().await.unwrap().unwrap();
            let text = first.into_text().unwrap();
            let parsed: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
            assert_eq!(parsed["type"], "session.update");
            assert_eq!(
                parsed["session"]["input_audio_transcription"]["model"],
                "gpt-4o-mini-transcribe"
            );

            // Receive uplink audio while client is concurrently awaiting downlink.
            let audio_frame = ws.next().await.unwrap().unwrap();
            let audio_json: serde_json::Value =
                serde_json::from_str(audio_frame.into_text().unwrap().as_str()).unwrap();
            assert_eq!(audio_json["type"], "input_audio_buffer.append");

            // Send Ping and verify Pong comes back cleanly.
            ws.send(Message::Ping(b"ping-check".to_vec().into()))
                .await
                .unwrap();
            let pong = ws.next().await.unwrap().unwrap();
            assert_eq!(pong, Message::Pong(b"ping-check".to_vec().into()));

            // Send response audio delta to unblock client step().
            ws.send(Message::Text(
                r#"{"type":"response.audio.delta","delta":"AQIDBA=="}"#.into(),
            ))
            .await
            .unwrap();

            // Wait for client close frame.
            let _ = ws.next().await;
        });

        let url = format!("ws://{addr}");
        let transport =
            OpenAiRealtimeTransport::connect_url(&url, "sk-test-key", "alloy", "Be concise.")
                .await
                .unwrap();
        let invoker = Arc::new(RecordingAgentInvoker {
            calls: Mutex::new(Vec::new()),
            reply: "ok".into(),
        });
        let mut session = DuplexSession::new("room-1", "agent-1", transport, invoker);
        let uplink = session.uplink();

        let step_handle = tokio::spawn(async move {
            let action = session.step().await.unwrap();
            (session, action)
        });

        // Stream audio over uplink while step_handle is actively polling downlink.
        uplink.send_user_audio(&[10, 20, 30, 40]).await.unwrap();

        let (mut session, action) = tokio::time::timeout(Duration::from_secs(3), step_handle)
            .await
            .expect("full-duplex step should complete")
            .unwrap();
        assert_eq!(
            action,
            Some(DuplexAction::PlayAudio {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
            })
        );
        session.close().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("mock server should finish cleanly")
            .unwrap();
    });
}

#[test]
fn openai_realtime_transport_maps_http_401_and_403_to_non_retryable_voice_bad_key() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for (status_line, code) in [("401 Unauthorized", 401u16), ("403 Forbidden", 403u16)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });

            let url = format!("ws://{addr}");
            let error = OpenAiRealtimeTransport::connect_url(&url, "sk-bad", "alloy", "Hi")
                .await
                .err()
                .expect("HTTP auth rejection must fail connect");
            match error {
                DaemonError::RelayTransport {
                    code: err_code,
                    retryable,
                    ..
                } => {
                    assert_eq!(
                        err_code, "voice_bad_key",
                        "HTTP {code} must map to voice_bad_key"
                    );
                    assert!(!retryable, "HTTP {code} must be non-retryable");
                }
                other => panic!("expected RelayTransport for HTTP {code}, got {other:?}"),
            }
            server.await.unwrap();
        }
    });
}

#[test]
fn openai_realtime_transport_rejects_non_wss_non_loopback_url() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let error = OpenAiRealtimeTransport::connect_url(
            "ws://api.openai.com/v1/realtime",
            "sk-test",
            "alloy",
            "Hi",
        )
        .await
        .err()
        .expect("plain ws:// to remote host must be rejected");
        match error {
            DaemonError::RelayTransport {
                code, retryable, ..
            } => {
                assert_eq!(code, "voice_duplex_connect_failed");
                assert!(!retryable);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    });
}

async fn next_ws_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> serde_json::Value {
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

        // 1. Client registers ask_chariox_agent via session.update on connect.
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

        // 2. Idle speech_started must NOT trigger a spurious response.cancel; uplink audio arrives cleanly.
        ws.send(Message::Text(
            serde_json::json!({ "type": "input_audio_buffer.speech_started" })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let uplink_frame = next_ws_json(&mut ws).await;
        assert_eq!(uplink_frame["type"], "input_audio_buffer.append");

        // 3. Server invokes ask_chariox_agent over the real WebSocket.
        let tool_call_start = Instant::now();
        let tool_call_frame = serde_json::json!({
            "type": "response.function_call_arguments.done",
            "call_id": "fc_vo07_1",
            "name": DUPLEX_AGENT_TOOL_NAME,
            "arguments": r#"{"prompt":"check build status"}"#,
        });
        ws.send(Message::Text(tool_call_frame.to_string().into()))
            .await
            .unwrap();

        // 4. Client returns conversation.item.create + response.create with agent reply.
        let item_create = next_ws_json(&mut ws).await;
        assert_eq!(item_create["type"], "conversation.item.create");
        assert_eq!(item_create["item"]["type"], "function_call_output");
        assert_eq!(item_create["item"]["call_id"], "fc_vo07_1");
        assert_eq!(item_create["item"]["output"], "Build passed with 0 errors.");

        let response_create = next_ws_json(&mut ws).await;
        assert_eq!(response_create["type"], "response.create");
        let tool_roundtrip_us = tool_call_start.elapsed().as_micros();

        // 5. Server streams PCM audio delta, then signals user speech barge-in.
        let encoded_pcm = base64::engine::general_purpose::STANDARD.encode(&server_audio_pcm);
        let audio_frame = serde_json::json!({
            "type": "response.audio.delta",
            "delta": encoded_pcm,
        });
        ws.send(Message::Text(audio_frame.to_string().into()))
            .await
            .unwrap();

        let barge_in_start = Instant::now();
        let speech_started = serde_json::json!({
            "type": "input_audio_buffer.speech_started",
        });
        ws.send(Message::Text(speech_started.to_string().into()))
            .await
            .unwrap();

        // 6. Client sends response.cancel over the real WebSocket on active barge-in.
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
    let uplink = session.uplink();

    // Idle speech_started stops playback locally without sending response.cancel, and uplink sends concurrently.
    let idle_barge = session.step().await.unwrap().unwrap();
    assert_eq!(idle_barge, DuplexAction::StopPlayback);
    uplink.send_user_audio(&[9, 8, 7, 6]).await.unwrap();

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

#[test]
fn row1053_openai_guidance_frames_include_session_update_system_item_and_optional_response_create()
{
    let guidance = DuplexGuidance::new("Offer Thursday at 3pm.")
        .with_updated_instructions("New call instructions.")
        .with_speak_now(true);
    let frames = OpenAiRealtimeCodec::guidance_frames(&guidance);
    assert_eq!(frames.len(), 3);
    let v0: serde_json::Value = serde_json::from_str(&frames[0]).unwrap();
    let v1: serde_json::Value = serde_json::from_str(&frames[1]).unwrap();
    let v2: serde_json::Value = serde_json::from_str(&frames[2]).unwrap();
    assert_eq!(v0["type"], "session.update");
    assert_eq!(v0["session"]["instructions"], "New call instructions.");
    assert_eq!(v1["type"], "conversation.item.create");
    assert_eq!(v1["item"]["role"], "system");
    assert!(v1["item"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Offer Thursday at 3pm."));
    assert_eq!(v2["type"], "response.create");

    let quiet = DuplexGuidance::new("Keep replies short.");
    assert_eq!(OpenAiRealtimeCodec::guidance_frames(&quiet).len(), 1);
}

#[test]
fn row1053_gemini_live_codec_encodes_and_parses_audio_guidance_barge_in_and_tools() {
    let setup: serde_json::Value = serde_json::from_str(&GeminiLiveCodec::setup_frame(
        GEMINI_LIVE_DEFAULT_MODEL,
        GEMINI_LIVE_DEFAULT_VOICE,
        "Disclosure first.",
    ))
    .unwrap();
    assert_eq!(setup["setup"]["model"], GEMINI_LIVE_DEFAULT_MODEL);
    assert_eq!(
        setup["setup"]["tools"][0]["functionDeclarations"][0]["name"],
        DUPLEX_AGENT_TOOL_NAME
    );

    let guidance = DuplexGuidance::new("Say Monday works.").with_speak_now(true);
    let gframe: serde_json::Value =
        serde_json::from_str(&GeminiLiveCodec::guidance_frame(&guidance)).unwrap();
    assert_eq!(gframe["clientContent"]["turnComplete"], true);
    assert!(gframe["clientContent"]["turns"][0]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Say Monday works."));

    let audio_b64 = base64::engine::general_purpose::STANDARD.encode([1_u8, 2, 3, 4]);
    let combined = serde_json::json!({
        "serverContent": {
            "interrupted": true,
            "inputTranscription": { "text": "Hello" },
            "outputTranscription": { "text": "Hi there" },
            "modelTurn": {
                "parts": [{
                    "inlineData": {
                        "mimeType": "audio/pcm;rate=24000",
                        "data": audio_b64
                    }
                }]
            },
            "turnComplete": true
        }
    })
    .to_string();
    let events = GeminiLiveCodec::parse_server_frame(&combined);
    assert_eq!(
        events,
        vec![
            DuplexEvent::BargeIn,
            DuplexEvent::TranscriptDelta {
                role: "user".into(),
                text: "Hello".into(),
            },
            DuplexEvent::TranscriptDelta {
                role: "assistant".into(),
                text: "Hi there".into(),
            },
            DuplexEvent::AudioDelta {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ,
            },
            DuplexEvent::ResponseFinished,
        ]
    );

    let tool_frame = serde_json::json!({
        "toolCall": {
            "functionCalls": [{
                "id": "gem-call-1",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "args": { "prompt": "check calendar" }
            }]
        }
    })
    .to_string();
    let tool_events = GeminiLiveCodec::parse_server_frame(&tool_frame);
    assert_eq!(
        tool_events,
        vec![DuplexEvent::ToolCall(DuplexToolCall {
            call_id: "gem-call-1".into(),
            name: DUPLEX_AGENT_TOOL_NAME.into(),
            arguments_json: "{\"prompt\":\"check calendar\"}".into(),
        })]
    );
}
