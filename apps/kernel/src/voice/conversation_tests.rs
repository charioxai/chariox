use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Notify};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::{read_aloud, Captions, NewConversation, Shared, VoiceConversations};
use crate::config::UserCredentialVaultConfig;
use crate::device::{DeviceEnvironment, DeviceServices};
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationEngine, VoiceConversationFeedEvent,
    VoiceConversationState, VoiceConversationTarget,
};
use crate::test_support::TestTempDir;
use crate::voice::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
use crate::voice::engine::{SynthesizedAudio, TtsEngine};
use crate::voice::remote::CloudVoiceServices;
use crate::voice::VoiceService;
use crate::voice_capabilities::duplex::{
    AgentToolInvoker, BoxFuture, OpenAiRealtimeCodec, TurnEnd,
};
use crate::voice_capabilities::gemini_live::{
    GeminiLiveCodec, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
};
use crate::voice_capabilities::{DuplexSessionManager, VaultKeyResolver};

fn caption(event: Option<VoiceConversationFeedEvent>) -> (u64, VoiceCaptionSpeaker, String) {
    match event {
        Some(VoiceConversationFeedEvent::Caption {
            line,
            speaker,
            text,
        }) => (line, speaker, text),
        other => panic!("expected a caption, got {other:?}"),
    }
}

#[test]
fn the_voice_line_grows_in_place_and_each_person_utterance_is_its_own_line() {
    let mut captions = Captions::default();
    use VoiceCaptionSpeaker::{Person, Voice};

    assert_eq!(
        caption(captions.add(Person, " Move the deploy to Thursday. ")),
        (0, Person, "Move the deploy to Thursday.".into())
    );
    assert_eq!(
        caption(captions.add(Voice, "On it")),
        (1, Voice, "On it".into())
    );
    assert_eq!(
        caption(captions.add(Voice, ", checking now.")),
        (1, Voice, "On it, checking now.".into())
    );
    assert_eq!(
        caption(captions.add(Person, "Thanks.")),
        (2, Person, "Thanks.".into())
    );
    assert_eq!(
        caption(captions.add(Person, "And the notes?")),
        (3, Person, "And the notes?".into())
    );
    assert_eq!(
        caption(captions.add(Voice, "Done")),
        (4, Voice, "Done".into())
    );
    captions.close_line();
    assert_eq!(
        caption(captions.add(Voice, "Anything else?")),
        (5, Voice, "Anything else?".into())
    );
}

struct TestKeys;

impl VaultKeyResolver for TestKeys {
    fn resolve_key(
        &self,
        _owner_id: &str,
        _provider_id: &str,
        _vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<zeroize::Zeroizing<String>, DaemonError> {
        Ok(zeroize::Zeroizing::new(
            "sk-conversation-test-key".to_owned(),
        ))
    }
}

struct SlowPaneAgent {
    started: Arc<Notify>,
    release: Arc<Notify>,
    reply: String,
}

impl AgentToolInvoker for SlowPaneAgent {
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

#[derive(Clone, Copy)]
enum ScriptMode {
    Normal,
    RejectTurnDetection,
    RejectAllSettings,
}

struct StandInRealtime {
    url: String,
    send: broadcast::Sender<Value>,
    received: Arc<Mutex<Vec<Value>>>,
}

impl StandInRealtime {
    async fn start(modes: &[ScriptMode]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (send, _) = broadcast::channel::<Value>(64);
        let received = Arc::new(Mutex::new(Vec::new()));
        let modes = modes.to_vec();
        let send_task = send.clone();
        let recv_task = Arc::clone(&received);
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((stream, _)) = listener.accept().await {
                let mode = modes.get(idx).copied().unwrap_or(ScriptMode::Normal);
                idx += 1;
                let mut rx = send_task.subscribe();
                let recv_log = Arc::clone(&recv_task);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    loop {
                        tokio::select! {
                            incoming = ws.next() => {
                                let Some(Ok(msg)) = incoming else { break };
                                let Message::Text(text) = msg else { continue };
                                let Ok(val) = serde_json::from_str::<Value>(&text) else { continue };
                                let kind = val["type"].as_str().unwrap_or_default().to_owned();
                                recv_log.lock().unwrap().push(val.clone());
                                if kind == "session.update" {
                                    let has_td = val["session"]["audio"]["input"]
                                        .get("turn_detection")
                                        .is_some();
                                    let reject = matches!(mode, ScriptMode::RejectAllSettings)
                                        || (matches!(mode, ScriptMode::RejectTurnDetection) && has_td);
                                    if reject {
                                        let err = json!({
                                            "type": "error",
                                            "error": {
                                                "type": "invalid_request_error",
                                                "code": "unsupported_value",
                                                "param": "session.audio.input.turn_detection",
                                                "message": "Unsupported value: semantic_vad"
                                            }
                                        });
                                        let _ = ws.send(Message::Text(err.to_string().into())).await;
                                        let _ = ws.send(Message::Close(Some(CloseFrame {
                                            code: CloseCode::Policy,
                                            reason: "unsupported setting".into(),
                                        }))).await;
                                        break;
                                    }
                                } else if kind == "response.create" {
                                    let delta = base64::engine::general_purpose::STANDARD
                                        .encode(vec![0x10u8; 4800]);
                                    for frame in [
                                        json!({ "type": "response.created" }),
                                        json!({ "type": "response.output_audio.delta", "delta": delta }),
                                        json!({ "type": "response.output_audio_transcript.done", "transcript": "Spoken on reconnected session." }),
                                        json!({ "type": "response.done" }),
                                    ] {
                                        if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            cmd = rx.recv() => {
                                let Ok(frame) = cmd else { break };
                                if frame["type"] == "__close" {
                                    let code = frame["code"].as_u64().unwrap_or(1000) as u16;
                                    let reason = frame["reason"].as_str().unwrap_or("bye").to_owned();
                                    let _ = ws.send(Message::Close(Some(CloseFrame {
                                        code: CloseCode::from(code),
                                        reason: reason.into(),
                                    }))).await;
                                    break;
                                }
                                if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        Self {
            url: format!("ws://{addr}/v1/realtime"),
            send,
            received,
        }
    }

    fn received(&self, kind: &str) -> Vec<Value> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v["type"].as_str() == Some(kind))
            .cloned()
            .collect()
    }
}

async fn until(label: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("timed out waiting for: {label}");
}

fn voiced_pcm_b64() -> String {
    let mut pcm = Vec::with_capacity(640);
    for i in 0..320 {
        let s: i16 = if i % 16 < 8 { 7000 } else { -7000 };
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(pcm)
}

#[tokio::test]
async fn conversation_reconnects_on_clean_closes_error_and_setting_refusal() {
    let dir = TestTempDir::new("conv-reconnect-cases");
    let standin = StandInRealtime::start(&[
        ScriptMode::Normal,
        ScriptMode::Normal,
        ScriptMode::Normal,
        ScriptMode::Normal,
        ScriptMode::Normal,
        ScriptMode::RejectTurnDetection,
        ScriptMode::Normal,
    ])
    .await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10), Duration::from_millis(20)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("initial session.update", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    // Clean closes 1000, 1008, 1011, 1013 + error event then close -> stays open and replays speech.
    for (idx, code) in [1000u16, 1008, 1011, 1013].into_iter().enumerate() {
        // Mark session healthy before next close.
        let _ = standin.send.send(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": format!("Turn {idx}")
        }));
        tokio::time::sleep(Duration::from_millis(20)).await;
        conversations
            .push_audio(
                "owner-1",
                &view.conversation_id,
                (idx as u64) + 1,
                &voiced_pcm_b64(),
            )
            .await
            .unwrap();
        let _ = standin
            .send
            .send(json!({ "type": "__close", "code": code, "reason": "peer close" }));
        let target = idx + 2;
        until(&format!("reconnected after {code}"), || {
            standin.received("session.update").len() >= target
        })
        .await;
    }

    // Setting refusal triggers TurnEnd::Minimal escalation (omits turn_detection/noise_reduction/reasoning).
    let _ = standin.send.send(json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "code": "unsupported_value",
            "param": "session.audio.input.turn_detection",
            "message": "Unsupported value: semantic_vad"
        }
    }));
    until("minimal setup reconnected", || {
        standin.received("session.update").len() >= 6
    })
    .await;
    let minimal_update = standin.received("session.update").last().unwrap().clone();
    assert!(minimal_update["session"]["audio"]["input"]
        .get("turn_detection")
        .is_none());
    assert!(minimal_update["session"]["audio"]["input"]
        .get("noise_reduction")
        .is_none());
    assert!(minimal_update["session"].get("reasoning").is_none());
    assert_eq!(conversations.list("owner-1").len(), 1);
    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn conversation_stops_cleanly_when_minimal_setup_is_also_refused() {
    let dir = TestTempDir::new("conv-minimal-refused");
    let standin =
        StandInRealtime::start(&[ScriptMode::Normal, ScriptMode::RejectAllSettings]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("conn 1 ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    let _ = standin.send.send(json!({
        "type": "error",
        "error": {
            "type": "invalid_request_error",
            "code": "unsupported_value",
            "param": "session.audio.input.turn_detection",
            "message": "Unsupported value: semantic_vad"
        }
    }));

    let ended = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(VoiceConversationFeedEvent::Ended { reason }) = watch.events.recv().await {
                return reason;
            }
        }
    })
    .await
    .expect("conversation must end cleanly when minimal setup is also refused");
    assert!(
        ended.contains("OpenAI rejected a session setting"),
        "{ended}"
    );
    assert_eq!(
        standin.received("session.update").len(),
        2,
        "must attempt minimal setup once and stop"
    );
}

#[tokio::test]
async fn conversation_delivers_in_flight_pane_agent_answer_after_mid_work_drop() {
    let dir = TestTempDir::new("conv-in-flight-agent");
    let standin = StandInRealtime::start(&[ScriptMode::Normal, ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10), Duration::from_millis(20)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "The quarterly report is ready in docs/q4.md.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("conn 1 ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    // Live model calls ask_chariox_agent; pane agent begins working.
    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-work-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check the quarterly report status\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .expect("pane agent must start working");

    // Line drops while pane agent is still working!
    let _ = standin
        .send
        .send(json!({ "type": "__close", "code": 1011, "reason": "drop while working" }));
    until("reconnected while agent works", || {
        standin.received("session.update").len() >= 2
    })
    .await;
    // Reconnected session instructions must note that the agent is working.
    let reconnect_update = &standin.received("session.update")[1];
    assert!(
        reconnect_update["session"]["instructions"]
            .as_str()
            .unwrap_or_default()
            .contains("currently working"),
        "reconnect instructions should note in-flight agent work: {reconnect_update}"
    );

    // Drain any immediate-ack feed events from conn 1 so we verify conn 2 speaks the answer.
    while watch.events.try_recv().is_ok() {}

    // Now pane agent finishes! Its answer must be delivered to conn 2 and spoken aloud on the feed.
    release.notify_one();
    until("reconnected session received agent answer guidance", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| v.to_string().contains("quarterly report is ready"))
    })
    .await;

    let mut got_audio = false;
    let mut got_caption = false;
    let mut saw_speaking = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !(got_audio && got_caption) {
            match watch.events.recv().await {
                Ok(VoiceConversationFeedEvent::Audio { .. }) => got_audio = true,
                Ok(VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Speaking,
                }) => saw_speaking = true,
                Ok(VoiceConversationFeedEvent::Caption { text, .. })
                    if text.contains("Spoken on reconnected session.") =>
                {
                    got_caption = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("reconnected session must speak the agent's answer aloud on the feed");

    // Must not stay stuck in Thinking while speaking or after the detached answer finishes.
    assert!(
        saw_speaking,
        "conversation must transition out of Thinking to Speaking when detached answer plays"
    );
    until(
        "conversation returns to Listening after detached answer finishes",
        || {
            conversations
                .list("owner-1")
                .into_iter()
                .find(|v| v.conversation_id == view.conversation_id)
                .is_some_and(|v| v.state == VoiceConversationState::Listening)
        },
    )
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn conversation_end_succeeds_when_duplex_session_is_already_removed() {
    let dir = TestTempDir::new("conv-end-unknown-session");
    let standin = StandInRealtime::start(&[ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        Arc::clone(&sessions),
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    until("conn 1 ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    // Simulate the race where DuplexSessionManager already removed the dropped session
    // before run_live_conversation clears active_session_id (e.g. during resolve_drop_reason).
    let open = conversations
        .owned("owner-1", &view.conversation_id)
        .unwrap();
    let sid = open
        .shared
        .active_session_id()
        .expect("active session id must be set");
    sessions.stop_session("owner-1", &sid).await.unwrap();
    open.shared.set_active_session_id(Some(sid));

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .expect("ending a conversation whose duplex session was already removed must return Ok");
}

#[tokio::test]
async fn response_finished_closes_caption_line_and_returns_speaking_to_listening() {
    let standin = StandInRealtime::start(&[ScriptMode::Normal]).await;
    let dir = TestTempDir::new("conv-response-finished");
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        Arc::clone(&sessions),
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let mut feed = conversations
        .subscribe_feed("owner-1", &view.conversation_id)
        .expect("subscribe_feed returns feed receiver");
    until("conn 1 ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    let delta = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 320]);
    for frame in [
        json!({ "type": "response.created" }),
        json!({ "type": "response.output_audio.delta", "delta": delta }),
        json!({ "type": "response.output_audio_transcript.done", "transcript": "First reply." }),
        json!({ "type": "response.done" }),
        json!({ "type": "response.created" }),
        json!({ "type": "response.output_audio_transcript.done", "transcript": "Second reply." }),
        json!({ "type": "response.done" }),
    ] {
        let _ = standin.send.send(frame);
    }

    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(50), feed.recv()).await {
            events.push(event);
            let voice_count = events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        VoiceConversationFeedEvent::Caption {
                            speaker: VoiceCaptionSpeaker::Voice,
                            ..
                        }
                    )
                })
                .count();
            if voice_count >= 2
                && events.iter().any(|e| {
                    matches!(
                        e,
                        VoiceConversationFeedEvent::State {
                            state: VoiceConversationState::Listening
                        }
                    )
                })
            {
                break;
            }
        }
    }

    let speaking_idx = events
        .iter()
        .position(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Speaking
                }
            )
        })
        .expect("Speaking state emitted");
    let listening_idx = events
        .iter()
        .rposition(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Listening
                }
            )
        })
        .expect("Listening state emitted after ResponseFinished");
    assert!(
        listening_idx > speaking_idx,
        "Listening must follow Speaking on ResponseFinished: {events:?}"
    );

    let voice_captions: Vec<(u64, String)> = events
        .iter()
        .filter_map(|e| match e {
            VoiceConversationFeedEvent::Caption {
                line,
                speaker: VoiceCaptionSpeaker::Voice,
                text,
            } => Some((*line, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        voice_captions,
        vec![
            (0, "First reply.".to_owned()),
            (1, "Second reply.".to_owned()),
        ],
        "ResponseFinished must close caption line so consecutive replies do not concatenate"
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

struct RecordingEngine {
    spoken: Mutex<Vec<String>>,
    delay: Duration,
}

impl TtsEngine for RecordingEngine {
    fn synthesize(
        &self,
        _dir: &Path,
        voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.spoken.lock().unwrap().push(text.to_owned());
        Ok(SynthesizedAudio {
            pcm: vec![0x22u8; 320],
            sample_rate_hz: voice.sample_rate_hz,
        })
    }

    fn release(&self) {}
}

fn test_voice_service(delay: Duration) -> (TestTempDir, Arc<VoiceService>, Arc<RecordingEngine>) {
    let tmp = TestTempDir::new("read-aloud-fast-end");
    let model_bytes = b"onnx";
    let config_bytes = b"{}";
    let runtime_dir = RuntimeSpec::runtime_dir(tmp.path());
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::write(runtime_dir.join("piper"), b"bin").unwrap();
    std::fs::write(RuntimeSpec::installed_marker_path(tmp.path()), "test-sha").unwrap();
    std::fs::write(tmp.path().join("en.onnx"), model_bytes).unwrap();
    std::fs::write(tmp.path().join("en.onnx.json"), config_bytes).unwrap();
    let catalog = VoiceCatalog {
        runtime: Some(RuntimeSpec {
            id: "piper-test".to_owned(),
            archive: FileSpec {
                file_name: "piper.tar.gz".to_owned(),
                url: "http://127.0.0.1/piper.tar.gz".to_owned(),
                sha256: "test-sha".to_owned(),
                size_bytes: 3,
            },
            executable_relpath: "piper".to_owned(),
            library_relpath: ".".to_owned(),
        }),
        voices: vec![VoiceSpec {
            id: "en-test".to_owned(),
            language: "en".to_owned(),
            sample_rate_hz: 22_050,
            model: FileSpec {
                file_name: "en.onnx".to_owned(),
                url: "http://127.0.0.1/en.onnx".to_owned(),
                sha256: String::new(),
                size_bytes: model_bytes.len() as u64,
            },
            config: FileSpec {
                file_name: "en.onnx.json".to_owned(),
                url: "http://127.0.0.1/en.onnx.json".to_owned(),
                sha256: String::new(),
                size_bytes: config_bytes.len() as u64,
            },
        }],
    };
    let engine = Arc::new(RecordingEngine {
        spoken: Mutex::new(Vec::new()),
        delay,
    });
    let service = VoiceService::with_parts(
        tmp.path().to_path_buf(),
        catalog,
        engine.clone(),
        CloudVoiceServices::default(),
    );
    (tmp, service, engine)
}

#[tokio::test]
async fn read_aloud_speaks_one_sentence_immediately_on_turn_complete_without_quiet_wait() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-1",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-1".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    let started = Instant::now();
    voice
        .replies()
        .publish("sess-1", "agent-1", Some("m1"), b"The sky is blue.", false);
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    let first_audio = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if matches!(feed.recv().await, Ok(VoiceConversationFeedEvent::Audio { .. })) {
                break started.elapsed();
            }
        }
    })
    .await
    .expect("one-sentence answer must start speaking immediately at turn complete without waiting 1.2 s");
    assert!(
        first_audio < Duration::from_millis(500),
        "expected immediate flush under 500 ms, got {first_audio:?}"
    );

    // Waiting past READ_ALOUD_QUIET must not speak the sentence a second time.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    task.abort();
    assert_eq!(*engine.spoken.lock().unwrap(), vec!["The sky is blue."]);
}

#[tokio::test]
async fn row_2544_read_aloud_pause_stops_playback_suppresses_double_speak_and_resumes_after() {
    let dir = TestTempDir::new("conv-read-aloud-pause");
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let sessions = DuplexSessionManager::with_test_config(Arc::new(TestKeys), None, 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::new(sessions, device);

    let view = conversations
        .start_read_aloud(super::NewReadAloud {
            owner_id: "owner-1".into(),
            from_device_screen: true,
            target: VoiceConversationTarget {
                session_id: "sess-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Assistant".into(),
            voice: voice.clone(),
            vault: None,
            vault_open: None,
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();

    // Read-aloud alone must not count as a live conversation.
    assert!(
        !conversations.has_live_conversation("owner-1"),
        "ReadAloud alone must not block double-press as a live conversation"
    );

    // Pausing read-aloud during press-to-talk halts playback immediately and keeps the session open.
    let pause = conversations.suspend_read_aloud("owner-1");
    let saw_stop = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if matches!(
                watch.events.recv().await,
                Ok(VoiceConversationFeedEvent::StopPlayback)
            ) {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        saw_stop,
        "suspend_read_aloud must emit StopPlayback immediately"
    );
    assert_eq!(
        conversations.list("owner-1").len(),
        1,
        "pausing must keep the ReadAloud session alive so speaker setting stays ON"
    );

    // A reply emitted during press-to-talk must NOT be spoken by read-aloud (no double speaking).
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("press-turn"),
        b"Spoken by press to talk only.",
        false,
    );
    voice.replies().publish_turn_complete("sess-1", "agent-1");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        engine.spoken.lock().unwrap().is_empty(),
        "paused read-aloud must not speak replies emitted during press-to-talk"
    );

    // Once press-to-talk finishes, read-aloud resumes and speaks the next typed reply cleanly.
    drop(pause);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        engine.spoken.lock().unwrap().is_empty(),
        "resuming read-aloud must not replay suppressed press-to-talk turns"
    );

    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("typed-turn"),
        b"Read aloud resumes cleanly.",
        false,
    );
    voice.replies().publish_turn_complete("sess-1", "agent-1");
    until("resumed read-aloud speaks next typed reply", || {
        *engine.spoken.lock().unwrap() == vec!["Read aloud resumes cleanly."]
    })
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn read_aloud_multi_sentence_speaks_each_once_with_no_loss_or_duplicate() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-2",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-2".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"First sentence. Second",
        false,
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    voice
        .replies()
        .publish("sess-1", "agent-1", Some("m1"), b" finishes now.", false);
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["First sentence.", "Second finishes now."]
    );

    // Second TurnComplete or quiet timeout must never duplicate any sentence.
    voice.replies().publish_turn_complete("sess-1", "agent-1");
    tokio::time::sleep(Duration::from_millis(1300)).await;
    task.abort();
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["First sentence.", "Second finishes now."]
    );
}

#[tokio::test]
async fn read_aloud_interrupted_turn_is_not_read_to_the_end() {
    let (_tmp, voice, engine) = test_voice_service(Duration::from_millis(120));
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-3",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-3".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    // Three sentences burst, then person interrupts during sentence 1.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"First sentence. Second sentence. Third tail",
        false,
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    voice.replies().publish_turn_cancelled("sess-1", "agent-1");

    let saw_stop = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if matches!(
                feed.recv().await,
                Ok(VoiceConversationFeedEvent::StopPlayback)
            ) {
                break true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(saw_stop, "interrupted turn must emit StopPlayback");

    // Even after READ_ALOUD_QUIET passes, unsaid sentences must not be read.
    tokio::time::sleep(Duration::from_millis(1350)).await;
    task.abort();
    let spoken = engine.spoken.lock().unwrap().clone();
    assert!(
        !spoken
            .iter()
            .any(|s| s.contains("Third") || s.contains("Second")),
        "interrupted answer must not read remaining sentences to the end, got {spoken:?}"
    );
}

#[tokio::test]
async fn read_aloud_tool_pause_mid_answer_continues_reading() {
    let (_tmp, voice, engine) = test_voice_service(Duration::ZERO);
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-4",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Agent".to_owned(),
        VoiceConversationEngine::ReadAloud {
            service: "local".to_owned(),
        },
    );
    let task = tokio::spawn(read_aloud(
        Weak::new(),
        "read-aloud-4".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    // Agent speaks before running a tool, then pauses longer than READ_ALOUD_QUIET.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"Checking the workspace.",
        true,
    );
    tokio::time::sleep(Duration::from_millis(1350)).await;
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["Checking the workspace."]
    );

    // Tool finishes and agent appends the result to the same merge key, then completes turn.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"Checking the workspace. All tests passed.",
        true,
    );
    voice.replies().publish_turn_complete("sess-1", "agent-1");

    tokio::time::sleep(Duration::from_millis(250)).await;
    task.abort();
    assert_eq!(
        *engine.spoken.lock().unwrap(),
        vec!["Checking the workspace.", "All tests passed."]
    );
}

struct ScriptedAgentSlot {
    started: Arc<Notify>,
    release: Arc<Notify>,
    outcome: Mutex<Option<Result<String, DaemonError>>>,
}

impl ScriptedAgentSlot {
    fn new(outcome: Result<String, DaemonError>) -> Arc<Self> {
        Arc::new(Self {
            started: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            outcome: Mutex::new(Some(outcome)),
        })
    }
}

struct KeyedSlowAgent {
    slots: HashMap<String, Arc<ScriptedAgentSlot>>,
}

impl AgentToolInvoker for KeyedSlowAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let slot = self
            .slots
            .get(prompt)
            .cloned()
            .unwrap_or_else(|| panic!("unexpected agent prompt: {prompt}"));
        Box::pin(async move {
            slot.started.notify_one();
            slot.release.notified().await;
            slot.outcome
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Ok(String::new()))
        })
    }
}

struct ManualStandInRealtime {
    url: String,
    send: broadcast::Sender<Value>,
    received: Arc<Mutex<Vec<Value>>>,
}

impl ManualStandInRealtime {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (send, _) = broadcast::channel::<Value>(64);
        let received = Arc::new(Mutex::new(Vec::new()));
        let send_task = send.clone();
        let recv_task = Arc::clone(&received);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut rx = send_task.subscribe();
                let recv_log = Arc::clone(&recv_task);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    loop {
                        tokio::select! {
                            incoming = ws.next() => {
                                let Some(Ok(msg)) = incoming else { break };
                                let Message::Text(text) = msg else { continue };
                                let Ok(val) = serde_json::from_str::<Value>(&text) else { continue };
                                recv_log.lock().unwrap().push(val);
                            }
                            cmd = rx.recv() => {
                                let Ok(frame) = cmd else { break };
                                if frame["type"] == "__close" {
                                    let _ = ws.send(Message::Close(Some(CloseFrame {
                                        code: CloseCode::Normal,
                                        reason: "close".into(),
                                    }))).await;
                                    break;
                                }
                                if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        Self {
            url: format!("ws://{addr}/v1/realtime"),
            send,
            received,
        }
    }

    fn received_all(&self) -> Vec<Value> {
        self.received.lock().unwrap().clone()
    }

    fn received_type(&self, kind: &str) -> Vec<Value> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v["type"].as_str() == Some(kind))
            .cloned()
            .collect()
    }
}

fn assert_talk_instruction_and_tool_description(instructions: &str, tool_desc: &str) {
    let lower_inst = instructions.to_ascii_lowercase();
    assert!(
        !lower_inst.contains("you do not do the work yourself"),
        "Talk instruction must not tell voice to delegate everything: {instructions}"
    );
    assert!(
        !lower_inst.contains("whenever the person asks for anything"),
        "Talk instruction must not tell voice to hand over every question: {instructions}"
    );
    assert!(
        lower_inst.contains("answer") && lower_inst.contains("yourself"),
        "Talk instruction must tell voice to answer what it can directly: {instructions}"
    );
    assert!(
        lower_inst.contains("only") && lower_inst.contains("ask_chariox_agent"),
        "Talk instruction must restrict ask_chariox_agent: {instructions}"
    );
    assert!(
        lower_inst.contains("room") && (lower_inst.contains("data") || lower_inst.contains("files")),
        "Talk instruction must specify handover for person's data, Room work, or actions: {instructions}"
    );

    let lower_tool = tool_desc.to_ascii_lowercase();
    assert!(
        !lower_tool.contains("answer a technical question")
            && !lower_tool.contains("check context, or make a decision"),
        "Talk tool description must be separated from Calls' shared string: {tool_desc}"
    );
    assert!(
        lower_tool.contains("only")
            && lower_tool.contains("room")
            && (lower_tool.contains("data") || lower_tool.contains("files"))
            && lower_tool.contains("action"),
        "Talk tool description must restrict handover to person's data, Room work, or actions: {tool_desc}"
    );
}

#[tokio::test]
async fn talk_openai_session_update_keeps_simple_questions_in_voice_and_preserves_calls_default() {
    let dir = TestTempDir::new("conv-talk-openai-prompt-sep");
    let standin = StandInRealtime::start(&[ScriptMode::Normal, ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("initial session.update", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    // Trigger reconnect to confirm Talk's tool description survives reconnect too.
    let _ = standin
        .send
        .send(json!({ "type": "__close", "code": 1011, "reason": "reconnect check" }));
    until("reconnected session.update", || {
        standin.received("session.update").len() >= 2
    })
    .await;

    for (idx, update) in standin
        .received("session.update")
        .iter()
        .take(2)
        .enumerate()
    {
        let instructions = update["session"]["instructions"]
            .as_str()
            .unwrap_or_default();
        let tool_desc = update["session"]["tools"][0]["description"]
            .as_str()
            .unwrap_or_default();
        assert_talk_instruction_and_tool_description(instructions, tool_desc);
        assert!(
            instructions.contains("Claude"),
            "session.update[{idx}] must name the Room agent"
        );
    }

    // Calls' default OpenAI Realtime session.update must stay byte-for-byte unchanged.
    let calls_update: Value = serde_json::from_str(&OpenAiRealtimeCodec::session_update_frame(
        "marin",
        "Call prompt.",
        TurnEnd::Certain,
    ))
    .unwrap();
    assert_eq!(
        calls_update["session"]["tools"][0]["description"],
        "Ask the focused Chariox agent to inspect files, run commands, or answer a technical question."
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_gemini_setup_frame_uses_talk_tool_description_and_preserves_calls_default() {
    let dir = TestTempDir::new("conv-talk-gemini-prompt-sep");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "gemini".into(),
            voice: Some(GEMINI_LIVE_DEFAULT_VOICE.into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("gemini setup frame received", || {
        standin
            .received_all()
            .iter()
            .any(|v| v.get("setup").is_some())
    })
    .await;

    let setup = standin
        .received_all()
        .into_iter()
        .find(|v| v.get("setup").is_some())
        .unwrap();
    let instructions = setup["setup"]["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let tool_desc = setup["setup"]["tools"][0]["functionDeclarations"][0]["description"]
        .as_str()
        .unwrap_or_default();
    assert_talk_instruction_and_tool_description(instructions, tool_desc);

    // Calls' default Gemini Live setup frame must stay byte-for-byte unchanged.
    let calls_setup: Value = serde_json::from_str(&GeminiLiveCodec::setup_frame(
        GEMINI_LIVE_DEFAULT_MODEL,
        GEMINI_LIVE_DEFAULT_VOICE,
        "Call prompt.",
    ))
    .unwrap();
    assert_eq!(
        calls_setup["setup"]["tools"][0]["functionDeclarations"][0]["description"],
        "Ask the supervising Chariox agent to inspect files, run commands, check context, or make a decision."
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_handover_acknowledges_immediately_stays_free_to_talk_and_binds_two_open_questions() {
    let dir = TestTempDir::new("conv-talk-nonblocking");
    let standin = StandInRealtime::start(&[ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );

    let slot1 = ScriptedAgentSlot::new(Ok("Branch is clean with two commits ahead.".into()));
    let slot2 = ScriptedAgentSlot::new(Ok("All fourteen tests passed.".into()));
    let mut slots = HashMap::new();
    slots.insert("Check my git status".to_owned(), Arc::clone(&slot1));
    slots.insert("Check the test log".to_owned(), Arc::clone(&slot2));
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(KeyedSlowAgent { slots });

    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("conn ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    // 1. Hand over Question 1; agent stays blocked on slot1.release.
    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-bg-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check my git status\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), slot1.started.notified())
        .await
        .expect("agent 1 must start");

    // Must return immediate function_call_output + response.create BEFORE agent 1 finishes.
    until("immediate function_call_output for call-bg-1", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| {
                v["item"]["type"].as_str() == Some("function_call_output")
                    && v["item"]["call_id"].as_str() == Some("call-bg-1")
            })
    })
    .await;
    let ack_output = standin
        .received("conversation.item.create")
        .into_iter()
        .find(|v| {
            v["item"]["type"].as_str() == Some("function_call_output")
                && v["item"]["call_id"].as_str() == Some("call-bg-1")
        })
        .unwrap()["item"]["output"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let ack_lower = ack_output.to_ascii_lowercase();
    assert!(
        ack_lower.contains("not")
            && ack_lower.contains("guess")
            && ack_lower.contains("once")
            && ack_lower.contains("language")
            && ack_lower.contains("progress"),
        "immediate ack must warn answer is not ready yet, forbid guessing/made-up progress, use spoken language, and say once: {ack_output}"
    );

    // State must return to Listening (free to talk) even while agent 1 is still working.
    until("free to talk (Listening) while agent 1 works", || {
        conversations
            .list("owner-1")
            .into_iter()
            .find(|v| v.conversation_id == view.conversation_id)
            .is_some_and(|v| v.state == VoiceConversationState::Listening)
            && !standin.received("response.create").is_empty()
    })
    .await;

    // 2. While agent 1 is STILL running, person talks directly and gets an answer immediately.
    let delta = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 320]);
    for frame in [
        json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "What is 6 times 7?" }),
        json!({ "type": "response.created" }),
        json!({ "type": "response.output_audio.delta", "delta": delta }),
        json!({ "type": "response.output_audio_transcript.done", "transcript": "Forty-two." }),
        json!({ "type": "response.done" }),
    ] {
        let _ = standin.send.send(frame);
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(VoiceConversationFeedEvent::Caption {
                speaker: VoiceCaptionSpeaker::Voice,
                text,
                ..
            }) = watch.events.recv().await
            {
                if text.contains("Forty-two.") {
                    break;
                }
            }
        }
    })
    .await
    .expect("direct voice answer must arrive while agent 1 is still working");

    // 3. Hand over Question 2 while Question 1 is STILL open.
    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-bg-2",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check the test log\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), slot2.started.notified())
        .await
        .expect("agent 2 must start");
    until("immediate function_call_output for call-bg-2", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| {
                v["item"]["type"].as_str() == Some("function_call_output")
                    && v["item"]["call_id"].as_str() == Some("call-bg-2")
            })
    })
    .await;
    until("Listening after ack 2", || {
        conversations
            .list("owner-1")
            .into_iter()
            .find(|v| v.conversation_id == view.conversation_id)
            .is_some_and(|v| v.state == VoiceConversationState::Listening)
            && standin.received("response.create").len() >= 2
    })
    .await;

    // 4. Finish Question 2 FIRST, then Question 1: each guidance must name its own question.
    slot2.release.notify_one();
    until("guidance for Question 2", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check the test log") && s.contains("All fourteen tests passed.")
            })
    })
    .await;

    slot1.release.notify_one();
    until("guidance for Question 1", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check my git status")
                    && s.contains("Branch is clean with two commits ahead.")
            })
    })
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_background_answer_waits_for_active_reply_to_finish_before_speaking() {
    let dir = TestTempDir::new("conv-talk-wait-active-reply");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "Fast answer from agent.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    // Start handover; standin receives immediate ack and starts speaking (no response.done yet).
    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-fast-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check build status\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("immediate ack sent", || {
        standin.received_type("response.create").len() == 1
    })
    .await;

    // Voice begins speaking its ack sentence and has NOT sent response.done yet.
    let delta = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 320]);
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": delta }));

    // Agent finishes while the voice is STILL mid-sentence!
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| v.to_string().contains("Fast answer from agent.")),
        "must not inject response.create while voice is still speaking (avoids conversation_already_has_active_response)"
    );

    // Voice finishes its ack sentence -> agent answer must be delivered immediately.
    let _ = standin.send.send(json!({ "type": "response.done" }));
    until("agent answer delivered after response.done", || {
        standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check build status") && s.contains("Fast answer from agent.")
            })
            && standin.received_type("response.create").len() >= 2
    })
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_background_answer_waits_while_person_is_speaking_and_delivers_after_turn() {
    let dir = TestTempDir::new("conv-talk-wait-person-speaking");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "Calendar is free at three.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-cal-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check my afternoon calendar\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("ack sent", || {
        standin.received_type("response.create").len() == 1
    })
    .await;
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Person begins speaking; agent finishes mid-sentence.
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    tokio::time::sleep(Duration::from_millis(40)).await;
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| v.to_string().contains("Calendar is free at three.")),
        "must not talk over the person while speech_started is active"
    );

    // Person stops speaking (no automatic reply starts) -> answer delivers after quiet beat.
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    until("agent answer delivered after person stopped", || {
        standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check my afternoon calendar")
                    && s.contains("Calendar is free at three.")
            })
            && standin.received_type("response.create").len() >= 2
    })
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_agent_failure_timeout_and_stop_are_each_spoken_never_silent() {
    let dir = TestTempDir::new("conv-talk-errors-spoken");
    let standin = StandInRealtime::start(&[ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );

    let slot_timeout = ScriptedAgentSlot::new(Err(DaemonError::RelayTransport {
        operation: "voice_duplex",
        code: "voice_duplex_agent_timeout".into(),
        message: "The Chariox agent took too long to reply. Try asking again.".into(),
        retryable: true,
    }));
    let slot_fail = ScriptedAgentSlot::new(Err(DaemonError::RelayTransport {
        operation: "voice_conversation",
        code: "voice_conversation_prompt_refused".into(),
        message: "The agent did not take the request.".into(),
        retryable: false,
    }));
    let slot_stopped = ScriptedAgentSlot::new(Ok(String::new()));
    let mut slots = HashMap::new();
    slots.insert("Slow build check".to_owned(), Arc::clone(&slot_timeout));
    slots.insert("Run deploy".to_owned(), Arc::clone(&slot_fail));
    slots.insert("Inspect logs".to_owned(), Arc::clone(&slot_stopped));
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(KeyedSlowAgent { slots });

    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("conn ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    for (call_id, prompt, slot, expected_snippet) in [
        (
            "call-err-timeout",
            "Slow build check",
            slot_timeout,
            "took too long",
        ),
        (
            "call-err-fail",
            "Run deploy",
            slot_fail,
            "did not take the request",
        ),
        (
            "call-err-stopped",
            "Inspect logs",
            slot_stopped,
            "without a spoken answer",
        ),
    ] {
        let _ = standin.send.send(json!({
            "type": "response.function_call_arguments.done",
            "call_id": call_id,
            "name": "ask_chariox_agent",
            "arguments": json!({ "prompt": prompt }).to_string(),
        }));
        tokio::time::timeout(Duration::from_secs(3), slot.started.notified())
            .await
            .unwrap();
        until("immediate ack completed", || {
            standin
                .received("conversation.item.create")
                .iter()
                .any(|v| {
                    v["item"]["type"].as_str() == Some("function_call_output")
                        && v["item"]["call_id"].as_str() == Some(call_id)
                })
        })
        .await;
        slot.release.notify_one();
        until("failure/timeout/stop spoken guidance", || {
            standin
                .received("conversation.item.create")
                .iter()
                .any(|v| {
                    let s = v.to_string();
                    s.contains(prompt) && s.contains(expected_snippet)
                })
        })
        .await;
    }

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

struct DropTrackingAgent {
    started: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

impl AgentToolInvoker for DropTrackingAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        struct Guard(Arc<AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let started = Arc::clone(&self.started);
        let dropped = Arc::clone(&self.dropped);
        Box::pin(async move {
            let _guard = Guard(dropped);
            started.notify_one();
            std::future::pending::<Result<String, DaemonError>>().await
        })
    }
}

#[tokio::test]
async fn talk_end_during_in_flight_work_ends_at_once_and_aborts_talk_waiter() {
    let dir = TestTempDir::new("conv-talk-end-during-work");
    let standin = StandInRealtime::start(&[ScriptMode::Normal]).await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(DropTrackingAgent {
        started: Arc::clone(&started),
        dropped: Arc::clone(&dropped),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("conn ready", || {
        !standin.received("session.update").is_empty()
    })
    .await;

    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-end-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Long Room task\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("ack sent before end", || {
        standin
            .received("conversation.item.create")
            .iter()
            .any(|v| {
                v["item"]["type"].as_str() == Some("function_call_output")
                    && v["item"]["call_id"].as_str() == Some("call-end-1")
            })
    })
    .await;

    let t0 = Instant::now();
    conversations
        .end("owner-1", &view.conversation_id, "person ended talk")
        .await
        .unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "ending Talk must return at once while agent works: {:?}",
        t0.elapsed()
    );
    assert!(conversations.list("owner-1").is_empty());
    until("Talk waiter task aborted cleanly", || {
        dropped.load(Ordering::SeqCst)
    })
    .await;
}

struct StaticTranscriber(&'static str);

impl crate::calls::CallTranscriber for StaticTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> crate::calls::CallFuture<'a, String> {
        let text = self.0.to_owned();
        Box::pin(async move { Ok(text) })
    }
}

#[tokio::test]
async fn step_by_step_speaks_real_agent_reply_not_live_background_ack() {
    let (_voice_dir, voice, _engine) = test_voice_service(Duration::from_millis(1));
    let dir = TestTempDir::new("conv-step-by-step-real-reply");
    let sessions = DuplexSessionManager::with_test_config(Arc::new(TestKeys), None, 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "The build passed.".into(),
    });
    let view = conversations
        .start_step_by_step(
            NewConversation {
                owner_id: "owner-1".into(),
                from_device_screen: false,
                target: VoiceConversationTarget {
                    session_id: "room-1".into(),
                    agent_id: "agent-1".into(),
                },
                agent_name: "Claude".into(),
                provider_id: String::new(),
                voice: None,
                vault: None,
                invoker,
            },
            "Live voice is off.".into(),
            Arc::new(StaticTranscriber("How is the build?")),
            voice,
        )
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();

    // Send 600 ms voiced audio + 800 ms silence to trigger one StepByStep utterance.
    let mut seq = 1u64;
    let voiced_b64 = voiced_pcm_b64();
    let silent_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 640]);
    for _ in 0..30 {
        conversations
            .push_audio("owner-1", &view.conversation_id, seq, &voiced_b64)
            .await
            .unwrap();
        seq += 1;
    }
    for _ in 0..40 {
        conversations
            .push_audio("owner-1", &view.conversation_id, seq, &silent_b64)
            .await
            .unwrap();
        seq += 1;
    }

    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .expect("step-by-step agent must start");
    release.notify_one();

    let voice_text = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(VoiceConversationFeedEvent::Caption {
                speaker: VoiceCaptionSpeaker::Voice,
                text,
                ..
            }) = watch.events.recv().await
            {
                return text;
            }
        }
    })
    .await
    .expect("step-by-step must emit the agent's real reply caption");
    assert_eq!(voice_text, "The build passed.");

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

/// Sends `total_ms` of 24 kHz PCM16 audio in 100 ms chunks at 8x real-time speed followed by `response.done`.
async fn send_8x_audio_burst(send: &broadcast::Sender<Value>, total_ms: usize) -> Instant {
    let chunk_100ms_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4_800]);
    let chunks = total_ms / 100;
    let first_audio = Instant::now();
    let _ = send.send(json!({ "type": "response.created" }));
    for _ in 0..chunks {
        let _ = send.send(json!({
            "type": "response.output_audio.delta",
            "delta": chunk_100ms_b64,
        }));
        tokio::time::sleep(Duration::from_millis(12)).await;
    }
    let _ = send.send(json!({ "type": "response.done" }));
    first_audio
}

#[tokio::test]
async fn talk_playout_8x_burst_holds_background_answer_until_sound_ends() {
    let dir = TestTempDir::new("conv-playout-8x-burst");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "Deploy succeeded on staging.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-playout-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check staging deploy\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("ack response.create", || {
        standin.received_type("response.create").len() == 1
    })
    .await;

    // 800 ms of speech delivered in ~96 ms (8x real-time) + response.done.
    let first_audio = send_8x_audio_burst(&standin.send, 800).await;
    release.notify_one();

    // Well after response.done (~400 ms), audio is still sounding -> answer MUST still be held.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| v.to_string().contains("Deploy succeeded on staging.")),
        "background answer must wait until the 800 ms audio finishes sounding (elapsed {:?})",
        first_audio.elapsed()
    );

    // After the 800 ms audio finishes sounding, the answer MUST be delivered cleanly.
    until("background answer delivered after sound ends", || {
        standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check staging deploy") && s.contains("Deploy succeeded on staging.")
            })
            && standin.received_type("response.create").len() >= 2
    })
    .await;
    let delivered_at = first_audio.elapsed();
    assert!(
        delivered_at >= Duration::from_millis(760),
        "background answer started before 800 ms sound ended: {delivered_at:?}"
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_playout_interrupt_during_sound_keeps_background_answer_for_after_persons_turn() {
    let dir = TestTempDir::new("conv-playout-interrupt");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "Quarterly report is ready.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-playout-2",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check quarterly report\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("ack response.create", || {
        standin.received_type("response.create").len() == 1
    })
    .await;

    // 800 ms burst finishes on the wire in ~96 ms; agent finishes right after while sound still plays.
    let _ = send_8x_audio_burst(&standin.send, 800).await;
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(120)).await;

    // Person interrupts mid-sound!
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Answer MUST NOT have been sent before or during the person's interruption (otherwise StopPlayback would lose it).
    assert!(
        !standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| v.to_string().contains("Quarterly report is ready.")),
        "background answer must stay held through barge-in during sound so it is never lost"
    );

    // Person finishes their turn and gets a brief direct reply; then the held agent answer MUST be delivered.
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let short_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 480]);
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": short_b64 }));
    let _ = standin.send.send(json!({ "type": "response.done" }));

    until("held agent answer delivered after person's turn", || {
        standin
            .received_type("conversation.item.create")
            .iter()
            .any(|v| {
                let s = v.to_string();
                s.contains("Check quarterly report") && s.contains("Quarterly report is ready.")
            })
            && standin.received_type("response.create").len() >= 2
    })
    .await;

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_playout_keeps_speaking_state_until_sound_ends() {
    let dir = TestTempDir::new("conv-playout-speaking-state");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    let first_audio = send_8x_audio_burst(&standin.send, 800).await;

    // 300 ms after response.done (~400 ms total), sound still has ~440 ms left -> state MUST stay Speaking.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mid_state = conversations
        .list("owner-1")
        .into_iter()
        .find(|v| v.conversation_id == view.conversation_id)
        .map(|v| v.state);
    assert_eq!(
        mid_state,
        Some(VoiceConversationState::Speaking),
        "conversation must stay Speaking until the 800 ms audio finishes sounding (elapsed {:?})",
        first_audio.elapsed()
    );

    // Once the 800 ms audio finishes sounding, state MUST transition to Listening.
    until("Listening after sound ends", || {
        conversations
            .list("owner-1")
            .into_iter()
            .find(|v| v.conversation_id == view.conversation_id)
            .is_some_and(|v| v.state == VoiceConversationState::Listening)
    })
    .await;
    assert!(
        first_audio.elapsed() >= Duration::from_millis(760),
        "Listening arrived before sound finished: {:?}",
        first_audio.elapsed()
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_playout_speaker_off_delivers_background_answer_without_waiting() {
    let dir = TestTempDir::new("conv-playout-speaker-off");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        reply: "All migrations applied.".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    // Turn speaker OFF: nothing sounds, so the playout clock must NOT run.
    conversations
        .set_speaker("owner-1", &view.conversation_id, false)
        .unwrap();

    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call-muted-1",
        "name": "ask_chariox_agent",
        "arguments": "{\"prompt\":\"Check DB migrations\"}"
    }));
    tokio::time::timeout(Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    until("ack response.create", || {
        standin.received_type("response.create").len() == 1
    })
    .await;

    let _ = send_8x_audio_burst(&standin.send, 800).await;
    let done_at = Instant::now();
    release.notify_one();

    until(
        "muted speaker delivers answer without waiting for 800 ms playout",
        || {
            standin
                .received_type("conversation.item.create")
                .iter()
                .any(|v| {
                    let s = v.to_string();
                    s.contains("Check DB migrations") && s.contains("All migrations applied.")
                })
                && standin.received_type("response.create").len() >= 2
        },
    )
    .await;
    assert!(
        done_at.elapsed() < Duration::from_millis(350),
        "speaker-off must hand over answer without waiting for audio duration: {:?}",
        done_at.elapsed()
    );

    // Turning speaker on, bursting 800 ms, then muting mid-sound must clear the clock immediately.
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    conversations
        .set_speaker("owner-1", &view.conversation_id, true)
        .unwrap();
    let _ = send_8x_audio_burst(&standin.send, 800).await;
    let mute_at = Instant::now();
    conversations
        .set_speaker("owner-1", &view.conversation_id, false)
        .unwrap();
    until(
        "muting mid-sound clears playout clock and returns to Listening at once",
        || {
            conversations
                .list("owner-1")
                .into_iter()
                .find(|v| v.conversation_id == view.conversation_id)
                .is_some_and(|v| v.state == VoiceConversationState::Listening)
        },
    )
    .await;
    assert!(
        mute_at.elapsed() < Duration::from_millis(300),
        "muting speaker mid-sound must clear playout clock immediately: {:?}",
        mute_at.elapsed()
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_playout_end_during_sound_returns_at_once() {
    let dir = TestTempDir::new("conv-playout-end-now");
    let standin = ManualStandInRealtime::start().await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        sessions,
        device,
        vec![Duration::from_millis(10)],
    );
    let invoker: Arc<dyn AgentToolInvoker> = Arc::new(SlowPaneAgent {
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        reply: "ok".into(),
    });
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: false,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker,
        })
        .await
        .unwrap();
    let _watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    until("session.update", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    // Start 1,200 ms of speech at 8x speed (~144 ms on wire, >1,000 ms still sounding).
    let _ = send_8x_audio_burst(&standin.send, 1_200).await;
    let end_started = Instant::now();
    conversations
        .end("owner-1", &view.conversation_id, "person ended")
        .await
        .unwrap();
    assert!(
        end_started.elapsed() < Duration::from_millis(300),
        "End during sound must return at once without waiting for playout clock: {:?}",
        end_started.elapsed()
    );
    assert!(conversations.list("owner-1").is_empty());
}
