use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Notify};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::{Captions, NewConversation, VoiceConversations};
use crate::config::UserCredentialVaultConfig;
use crate::device::{DeviceEnvironment, DeviceServices};
use crate::error::DaemonError;
use crate::local::{
    VoiceCaptionSpeaker, VoiceConversationFeedEvent, VoiceConversationState,
    VoiceConversationTarget,
};
use crate::test_support::TestTempDir;
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture};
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
