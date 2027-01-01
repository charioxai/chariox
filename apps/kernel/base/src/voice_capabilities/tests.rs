// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::Duration;

use base64::Engine as _;
use chariox_app_package::v2::{Build, ManifestV2, RequiredFeature, RuntimeV2};
use chariox_app_package::{Capabilities, Limits, Publisher, Ui, VoiceCapability};
use chariox_app_runtime::installation::activation::AuthoritySet;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::duplex::{
    DuplexEvent, DuplexFrontTransport, DuplexGuidance, DuplexToolCall, OpenAiRealtimeCodec,
    OpenAiRealtimeTransport, ReplyUsage, TurnEnd, DUPLEX_AGENT_TOOL_NAME,
    OPENAI_REALTIME_SAMPLE_RATE_HZ,
};
use super::gemini_live::{
    GeminiLiveCodec, GeminiTurnTracker, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ,
};
use super::{
    app_voice_setup_plan, app_voice_setup_plan_with_available, providers_matching_capabilities,
};
use crate::error::DaemonError;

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
        app_contract_version: chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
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
        agent_actions: Vec::new(),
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
    // ElevenLabs has no realtime transport, so it is not offered for duplex.
    assert_eq!(plan.matching_provider_ids, vec!["openai", "gemini"]);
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
}

#[test]
fn openai_realtime_codec_builds_the_ga_session_update() {
    let update: serde_json::Value = serde_json::from_str(
        &OpenAiRealtimeCodec::session_update_frame("marin", "Be concise.", TurnEnd::Certain),
    )
    .unwrap();
    assert_eq!(update["type"], "session.update");
    let session = &update["session"];
    assert_eq!(session["type"], "realtime");
    assert_eq!(session["output_modalities"], serde_json::json!(["audio"]));
    assert_eq!(session["instructions"], "Be concise.");
    let pcm_24k = serde_json::json!({ "type": "audio/pcm", "rate": 24_000 });
    assert_eq!(session["audio"]["input"]["format"], pcm_24k);
    assert_eq!(
        session["audio"]["input"]["noise_reduction"]["type"],
        "near_field"
    );
    assert_eq!(
        session["audio"]["input"]["transcription"]["model"],
        "gpt-4o-transcribe"
    );
    assert_eq!(
        session["audio"]["input"]["turn_detection"]["type"],
        "semantic_vad"
    );
    assert_eq!(session["audio"]["output"]["format"], pcm_24k);
    assert_eq!(session["audio"]["output"]["voice"], "marin");
    assert_eq!(session["tools"][0]["type"], "function");
    assert_eq!(session["tools"][0]["name"], DUPLEX_AGENT_TOOL_NAME);
    assert_eq!(session["tool_choice"], "auto");
    for beta_field in [
        "modalities",
        "voice",
        "input_audio_format",
        "output_audio_format",
        "input_audio_transcription",
        "turn_detection",
    ] {
        assert!(
            session.get(beta_field).is_none(),
            "beta session field `{beta_field}` must not be sent"
        );
    }
}

/// Row 1053 D4: an OpenAI account with no API credit ended the live voice with a raw error nobody read; the account
/// errors a person can fix end it with a sentence that says how, and never quote OpenAI's text (it can hold key
/// characters).
#[test]
fn openai_account_errors_end_the_live_voice_with_a_plain_reason() {
    let reason = |frame: &str| match OpenAiRealtimeCodec::parse_server_frame(frame) {
        Some(DuplexEvent::SessionClosed {
            reason: Some(reason),
        }) => reason,
        other => panic!("expected a closing reason, got {other:?}"),
    };
    let no_credit = reason(
        r#"{"type":"error","error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota, please check your plan and billing details."}}"#,
    );
    assert!(
        no_credit.starts_with("Your OpenAI account has no API credit."),
        "{no_credit}"
    );
    let bad_key = reason(
        r#"{"type":"error","error":{"type":"invalid_request_error","code":"invalid_api_key","message":"Incorrect API key provided: sk-abc***wxyz."}}"#,
    );
    assert_eq!(
        bad_key,
        "OpenAI refused the saved API key. Replace it in Settings → Voice."
    );
    assert!(!bad_key.contains("sk-"));
    let limited = reason(
        r#"{"type":"error","error":{"type":"requests","code":"rate_limit_exceeded","message":"Rate limit reached."}}"#,
    );
    assert!(
        limited.starts_with("OpenAI is limiting requests"),
        "{limited}"
    );
}

#[test]
fn openai_realtime_codec_parses_ga_server_events() {
    let parse = OpenAiRealtimeCodec::parse_server_frame;
    assert_eq!(
        parse(r#"{"type":"response.created"}"#),
        Some(DuplexEvent::ResponseStarted)
    );
    assert_eq!(
        parse(r#"{"type":"response.done"}"#),
        Some(DuplexEvent::ResponseFinished(ReplyUsage::default()))
    );
    assert_eq!(
        parse(r#"{"type":"response.output_audio.delta","delta":"AQIDBA=="}"#),
        Some(DuplexEvent::AudioDelta {
            pcm: vec![1, 2, 3, 4],
            sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
        })
    );
    assert_eq!(
        parse(r#"{"type":"response.output_audio_transcript.delta","delta":"The office "}"#),
        Some(DuplexEvent::TranscriptDelta {
            role: "assistant".into(),
            text: "The office ".into(),
        })
    );
    assert_eq!(
        parse(
            r#"{"type":"response.output_audio_transcript.done","transcript":"The office is open."}"#
        ),
        Some(DuplexEvent::TranscriptFinal {
            role: "assistant".into(),
            text: "The office is open.".into(),
            item_id: None,
        })
    );
    assert_eq!(
        parse(
            r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"item_u1","transcript":"Is it open?"}"#
        ),
        Some(DuplexEvent::TranscriptFinal {
            role: "user".into(),
            text: "Is it open?".into(),
            item_id: Some("item_u1".into()),
        })
    );
    assert_eq!(
        parse(
            r#"{"type":"conversation.item.input_audio_transcription.failed","item_id":"item_u2","error":{"message":"unclear"}}"#
        ),
        Some(DuplexEvent::TranscriptFinal {
            role: "user".into(),
            text: String::new(),
            item_id: Some("item_u2".into()),
        })
    );
    assert_eq!(
        parse(r#"{"type":"input_audio_buffer.committed","item_id":"item_u1"}"#),
        Some(DuplexEvent::UserTurnCommitted {
            item_id: "item_u1".into(),
        })
    );
    assert_eq!(
        parse(r#"{"type":"input_audio_buffer.speech_started"}"#),
        Some(DuplexEvent::BargeIn)
    );
    assert_eq!(
        parse(r#"{"type":"input_audio_buffer.speech_stopped"}"#),
        Some(DuplexEvent::SpeechStopped)
    );
    assert_eq!(
        parse(
            r#"{"type":"response.function_call_arguments.done","call_id":"fc_1","name":"ask_chariox_agent","arguments":"{\"prompt\":\"hi\"}"}"#
        ),
        Some(DuplexEvent::ToolCall(DuplexToolCall {
            call_id: "fc_1".into(),
            name: DUPLEX_AGENT_TOOL_NAME.into(),
            arguments_json: r#"{"prompt":"hi"}"#.into(),
        }))
    );
    assert_eq!(
        parse(
            r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"no active response"}}"#
        ),
        Some(DuplexEvent::RecoverableError {
            code: "response_cancel_not_active".into(),
            message: "no active response".into(),
        })
    );
    assert_eq!(
        parse(
            r#"{"type":"error","error":{"code":"conversation_already_has_active_response","message":"busy"}}"#
        ),
        Some(DuplexEvent::RecoverableError {
            code: "conversation_already_has_active_response".into(),
            message: "busy".into(),
        })
    );
    assert_eq!(
        parse(
            r#"{"type":"error","error":{"code":"invalid_request_error","message":"bad session"}}"#
        ),
        Some(DuplexEvent::SessionClosed {
            reason: Some("OpenAI ended the live voice: bad session".into()),
        })
    );

    for beta_event in [
        r#"{"type":"response.audio.delta","delta":"AQIDBA=="}"#,
        r#"{"type":"response.audio_transcript.delta","delta":"hi"}"#,
        r#"{"type":"response.audio_transcript.done","transcript":"hi"}"#,
        r#"{"type":"response.cancelled"}"#,
    ] {
        assert_eq!(
            parse(beta_event),
            None,
            "beta event must be ignored: {beta_event}"
        );
    }
}

#[tokio::test]
async fn openai_realtime_transport_streams_uplink_while_reading_downlink_and_answers_ping() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();

        let first = next_ws_json(&mut ws).await;
        assert_eq!(first["type"], "session.update");
        assert_eq!(first["session"]["type"], "realtime");

        // Uplink audio arrives while the client is blocked reading the downlink.
        let audio = next_ws_json(&mut ws).await;
        assert_eq!(audio["type"], "input_audio_buffer.append");

        ws.send(Message::Ping(b"ping-check".to_vec().into()))
            .await
            .unwrap();
        let pong = ws.next().await.unwrap().unwrap();
        assert_eq!(pong, Message::Pong(b"ping-check".to_vec().into()));

        ws.send(Message::Text(
            r#"{"type":"response.output_audio.delta","delta":"AQIDBA=="}"#.into(),
        ))
        .await
        .unwrap();
        let _ = ws.next().await;
    });

    let mut transport = OpenAiRealtimeTransport::connect_url(
        &format!("ws://{addr}"),
        "sk-test-key",
        "marin",
        "Be concise.",
    )
    .await
    .unwrap();
    let uplink = transport.uplink();
    let reader = tokio::spawn(async move {
        let event = transport.next_event().await.unwrap();
        (transport, event)
    });

    uplink.send_user_audio(&[10, 20, 30, 40]).await.unwrap();

    let (_transport, event) = tokio::time::timeout(Duration::from_secs(3), reader)
        .await
        .expect("downlink event should arrive while uplink streams")
        .unwrap();
    assert_eq!(
        event,
        Some(DuplexEvent::AudioDelta {
            pcm: vec![1, 2, 3, 4],
            sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
        })
    );
    uplink.close().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("mock server should finish cleanly")
        .unwrap();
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
    assert_eq!(v0["session"]["type"], "realtime");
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
        GEMINI_LIVE_DEFAULT_MODEL,
        "models/gemini-2.5-flash-native-audio-preview-12-2025"
    );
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

    // Gemini writes a marker for a sound that is no word: the caller did not say it (row 1845).
    for (text, words) in [
        ("<noise>", None),
        ("<noise> Two, <noise>please.", Some(" Two, please.")),
        ("3 < 5 and 5 > 3", Some("3 < 5 and 5 > 3")),
        ("<", Some("<")),
    ] {
        let frame = serde_json::json!({"serverContent": {"inputTranscription": {"text": text}}});
        let expected: Vec<_> = words
            .map(|words: &str| DuplexEvent::TranscriptDelta {
                role: "user".into(),
                text: words.into(),
            })
            .into_iter()
            .collect();
        assert_eq!(
            GeminiLiveCodec::parse_server_frame(&frame.to_string()),
            expected,
            "{text}"
        );
    }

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
            DuplexEvent::ResponseStarted,
            DuplexEvent::TranscriptDelta {
                role: "assistant".into(),
                text: "Hi there".into(),
            },
            DuplexEvent::AudioDelta {
                pcm: vec![1, 2, 3, 4],
                sample_rate_hz: GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ,
            },
            DuplexEvent::ResponseFinished(ReplyUsage::default()),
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

#[test]
fn gemini_turn_tracker_opens_one_response_per_turn() {
    let output = |text: &str| {
        serde_json::json!({ "serverContent": { "outputTranscription": { "text": text } } })
            .to_string()
    };
    let frames = [
        output("Monday "),
        output("is free."),
        serde_json::json!({ "serverContent": { "generationComplete": true } }).to_string(),
        serde_json::json!({ "serverContent": { "turnComplete": true } }).to_string(),
        output("Anything "),
        serde_json::json!({ "serverContent": { "interrupted": true } }).to_string(),
        output("Sure."),
    ];
    let mut tracker = GeminiTurnTracker::default();
    let events: Vec<DuplexEvent> = frames
        .iter()
        .flat_map(|frame| {
            tracker
                .track(GeminiLiveCodec::parse_server_frame(frame))
                .collect::<Vec<_>>()
        })
        .collect();
    let assistant = |text: &str| DuplexEvent::TranscriptDelta {
        role: "assistant".into(),
        text: text.into(),
    };
    assert_eq!(
        events,
        vec![
            DuplexEvent::ResponseStarted,
            assistant("Monday "),
            assistant("is free."),
            DuplexEvent::ResponseFinished(ReplyUsage::default()),
            DuplexEvent::ResponseStarted,
            assistant("Anything "),
            DuplexEvent::BargeIn,
            DuplexEvent::ResponseStarted,
            assistant("Sure."),
        ]
    );
}

#[test]
fn live_voice_auto_talks_live_whenever_the_chosen_providers_key_is_saved() {
    use super::{LiveVoiceMode, LiveVoicePick, LiveVoiceSettings};
    let auto = LiveVoiceSettings::default();
    assert_eq!(
        auto.pick(&["gemini", "openai"]),
        LiveVoicePick::Live {
            provider_id: "gemini".into(),
            voice: None
        },
        "with none chosen, the first provider whose key is saved"
    );
    let LiveVoicePick::StepByStep {
        reason: Some(reason),
    } = auto.pick(&[])
    else {
        panic!("no key: the step-by-step voices, with the reason");
    };
    assert!(reason.contains("Settings → Voice"), "{reason}");

    let openai = LiveVoiceSettings {
        mode: LiveVoiceMode::Auto,
        provider: Some("openai".into()),
        voice: Some("marin".into()),
    };
    assert_eq!(
        openai.pick(&["gemini", "openai"]),
        LiveVoicePick::Live {
            provider_id: "openai".into(),
            voice: Some("marin".into())
        }
    );
    let LiveVoicePick::StepByStep {
        reason: Some(reason),
    } = openai.pick(&["gemini"])
    else {
        panic!("the chosen provider has no key: never another provider");
    };
    assert!(reason.contains("OpenAI"), "{reason}");

    let off = LiveVoiceSettings {
        mode: LiveVoiceMode::Off,
        ..openai
    };
    assert_eq!(
        off.pick(&["openai"]),
        LiveVoicePick::StepByStep { reason: None }
    );
}

#[test]
fn live_voice_choice_names_only_live_voice_providers() {
    use super::LiveVoiceSettings;
    let choice = |provider: &str| LiveVoiceSettings {
        provider: Some(provider.into()),
        ..LiveVoiceSettings::default()
    };
    assert_eq!(
        choice(" Gemini ").normalized().unwrap().provider.as_deref(),
        Some("gemini")
    );
    for refused in ["elevenlabs", "local-piper", "codex"] {
        let reason = choice(refused).normalized().unwrap_err();
        assert!(reason.contains("openai, gemini"), "{refused}: {reason}");
    }
}

/// Row 1334 / Row 1245: OpenAI Realtime must use high-eagerness semantic end-of-turn detection (`semantic_vad`,
/// `eagerness: "high"`) and `reasoning.effort = "minimal"` so finished phone turns reply under 1.5 s
/// at the ear without blind short silence cutoffs, while keeping `interrupt_response`, `near_field`
/// noise reduction, and `gpt-4o-transcribe`.
#[test]
fn row_1334_openai_realtime_session_update_uses_semantic_vad_without_blind_silence_cutoff() {
    let update: serde_json::Value = serde_json::from_str(
        &OpenAiRealtimeCodec::session_update_frame("marin", "Be concise.", TurnEnd::Certain),
    )
    .unwrap();
    let input = &update["session"]["audio"]["input"];
    let vad = &input["turn_detection"];
    assert_eq!(vad["type"], "semantic_vad");
    assert_eq!(vad["eagerness"], "high");
    assert_eq!(vad["create_response"], true);
    assert_eq!(vad["interrupt_response"], true);
    assert!(
        vad.get("silence_duration_ms").is_none(),
        "semantic_vad must not carry a blind silence_duration_ms cutoff: {vad}"
    );
    assert_eq!(update["session"]["reasoning"]["effort"], "minimal");
    assert_eq!(input["noise_reduction"]["type"], "near_field");
    assert_eq!(input["transcription"]["model"], "gpt-4o-transcribe");
}

/// Row 1334: on a call the service ends the caller's turn after 0.3 s of silence, although a fixed silence cuts into a
/// pause. That is on purpose: the reply is only made then, not heard. `calls/turn_end.rs` decides when the caller has
/// finished, and drops the reply when they go on. Any session that does not hold its replies keeps the service's own
/// judgement (the test above).
#[test]
fn row_1334_a_call_lets_the_service_start_its_reply_after_a_short_silence() {
    let update: serde_json::Value = serde_json::from_str(
        &OpenAiRealtimeCodec::session_update_frame("marin", "Be concise.", TurnEnd::Early),
    )
    .unwrap();
    let vad = &update["session"]["audio"]["input"]["turn_detection"];
    assert_eq!(
        *vad,
        serde_json::json!({
            "type": "server_vad",
            "silence_duration_ms": 300,
            "create_response": true,
            "interrupt_response": true,
        })
    );
}

/// Row 1334: taking an unheard reply back must never end the call, also when the service no longer has it.
#[test]
fn row_1334_an_unheard_reply_is_taken_back_and_a_refusal_of_that_is_harmless() {
    let frames: Vec<serde_json::Value> =
        OpenAiRealtimeCodec::drop_reply_frames(true, &["item_1".to_owned()])
            .iter()
            .map(|frame| serde_json::from_str(frame).unwrap())
            .collect();
    assert_eq!(frames[0]["type"], "response.cancel");
    assert_eq!(frames[1]["type"], "conversation.item.delete");
    assert_eq!(frames[1]["item_id"], "item_1");
    let refusal = |event_id: &serde_json::Value| {
        serde_json::json!({"type": "error", "error": {
            "type": "invalid_request_error", "code": "item_not_found",
            "message": "Item not found.", "event_id": event_id,
        }})
        .to_string()
    };
    assert!(matches!(
        OpenAiRealtimeCodec::parse_server_frame(&refusal(&frames[1]["event_id"])),
        Some(DuplexEvent::RecoverableError { .. })
    ));
    assert!(matches!(
        OpenAiRealtimeCodec::parse_server_frame(&refusal(&serde_json::json!("other"))),
        Some(DuplexEvent::SessionClosed { .. })
    ));
}

#[test]
fn row_1334_a_reply_reports_what_it_cost() {
    let done = r#"{"type":"response.done","response":{"status":"cancelled","usage":{
        "input_token_details":{"text_tokens":119,"audio_tokens":8,"cached_tokens":64},
        "output_token_details":{"text_tokens":30,"audio_tokens":90}}}}"#;
    assert_eq!(
        OpenAiRealtimeCodec::parse_server_frame(done),
        Some(DuplexEvent::ResponseFinished(ReplyUsage {
            input_text: 119,
            input_audio: 8,
            input_cached: 64,
            output_text: 30,
            output_audio: 90,
        }))
    );
}

/// Row 1334: Gemini Live setup must disable internal thinking tokens (`thinkingBudget: 0`) and
/// configure responsive automatic activity detection (`END_SENSITIVITY_HIGH`, `silenceDurationMs: 350`).
#[test]
fn row_1334_gemini_live_setup_disables_thinking_and_sets_fast_vad() {
    let setup: serde_json::Value = serde_json::from_str(&GeminiLiveCodec::setup_frame(
        GEMINI_LIVE_DEFAULT_MODEL,
        GEMINI_LIVE_DEFAULT_VOICE,
        "Be concise.",
    ))
    .unwrap();
    assert_eq!(
        setup["setup"]["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        0
    );
    let vad = &setup["setup"]["realtimeInputConfig"]["automaticActivityDetection"];
    assert_eq!(vad["endOfSpeechSensitivity"], "END_SENSITIVITY_HIGH");
    assert_eq!(vad["silenceDurationMs"], 350);
}

#[test]
fn row_2521_response_created_with_conversation_none_is_out_of_band() {
    let parse = OpenAiRealtimeCodec::parse_server_frame;
    assert_eq!(
        parse(r#"{"type":"response.created","response":{"conversation":"none"}}"#),
        Some(DuplexEvent::OutOfBandResponseStarted),
        "conversation:\"none\" must never classify as an in-band reply"
    );
    assert_eq!(
        parse(r#"{"type":"response.created","response":{"conversation_id":"none"}}"#),
        Some(DuplexEvent::OutOfBandResponseStarted),
        "conversation_id:\"none\" must classify as out-of-band"
    );
    assert_eq!(
        parse(r#"{"type":"response.created","response":{"conversation_id":"NONE"}}"#),
        Some(DuplexEvent::OutOfBandResponseStarted)
    );
    assert_eq!(
        parse(r#"{"type":"response.created","response":{"conversation_id":null}}"#),
        Some(DuplexEvent::OutOfBandResponseStarted)
    );
    assert_eq!(
        parse(r#"{"type":"response.created","response":{"conversation_id":"conv_live"}}"#),
        Some(DuplexEvent::InBandResponseStarted { readback_id: None })
    );
    assert_eq!(
        parse(
            r#"{"type":"response.created","response":{"conversation_id":"conv_live","metadata":{"chariox_readback_id":"42"}}}"#
        ),
        Some(DuplexEvent::InBandResponseStarted {
            readback_id: Some(42)
        })
    );
}
