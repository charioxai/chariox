// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;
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
use crate::test_temp_dir::TestTempDir;
use crate::voice::catalog::{FileSpec, RuntimeSpec, VoiceCatalog, VoiceSpec};
use crate::voice::engine::{SynthesizedAudio, TtsEngine};
use crate::voice::remote::CloudVoiceServices;
use crate::voice::VoiceService;
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture, DuplexAction, ReplyUsage};
use crate::voice_capabilities::DuplexMark;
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

#[tokio::test(start_paused = true)]
async fn response_finished_closes_caption_line_and_returns_speaking_to_listening() {
    let shared = Shared::new(
        "conv-response-finished",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    );
    let mut feed = shared.feed.subscribe();
    let mut replies = super::TalkReplies::default();

    replies.apply(
        &shared,
        DuplexAction::PlayAudio {
            pcm: vec![0u8; 320],
            sample_rate_hz: 24_000,
        },
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "First reply.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));
    // The provider is done before the speaker drains. Follow the same timer as the live loop.
    assert!(!replies.response_active);
    assert!(super::voice_still_sounding(
        &shared,
        replies.playout_ends_at
    ));
    assert_eq!(shared.view().state, VoiceConversationState::Speaking);
    super::sleep_until_optional(replies.playout_ends_at).await;
    replies.finish_playout(&shared);
    assert_eq!(shared.view().state, VoiceConversationState::Listening);
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Second reply.".to_owned(),
        },
    );

    let mut events = Vec::new();
    while let Ok(event) = feed.try_recv() {
        events.push(event);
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
        .position(|e| {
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
    let sessions = crate::voice_capabilities::DuplexSessionManager::new();
    let device = Arc::new(crate::device::DeviceServices::new(
        crate::device::DeviceEnvironment::without_buses(dir.path()),
    ));
    let conversations = super::VoiceConversations::new(sessions, device);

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

    assert!(
        !conversations.has_live_conversation("owner-1"),
        "ReadAloud alone must not block double-press as a live conversation"
    );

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
    let deadline = Instant::now() + Duration::from_secs(2);
    while *engine.spoken.lock().unwrap() != vec!["Read aloud resumes cleanly."] {
        assert!(
            Instant::now() < deadline,
            "resumed read-aloud did not speak next typed reply: {:?}",
            *engine.spoken.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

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
async fn read_aloud_block_boundary_flushes_pre_tool_sentence_and_interrupt_stops_cleanly() {
    let (_tmp, voice, engine) = test_voice_service(Duration::from_millis(80));
    let replies = voice.replies().listen("sess-1", "agent-1");
    let shared = Shared::new(
        "read-aloud-boundary",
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
        "read-aloud-boundary".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies,
        shared.clone(),
    ));

    // Pre-tool sentence without trailing space flushes at once on BlockBoundary (well before
    // READ_ALOUD_QUIET = 1200ms).
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m1"),
        b"I'm looking at your Friday.",
        false,
    );
    voice.replies().publish_block_boundary("sess-1", "agent-1");

    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    loop {
        if engine
            .spoken
            .lock()
            .unwrap()
            .iter()
            .any(|s| s == "I'm looking at your Friday.")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "pre-tool sentence must speak immediately on BlockBoundary, got {:?}",
            engine.spoken.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Talking over / interrupting after the boundary still emits StopPlayback and drops unsaid text.
    voice.replies().publish(
        "sess-1",
        "agent-1",
        Some("m2"),
        b"After tool sentence one. Unsaid tail after interrupt",
        false,
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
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
    assert!(
        saw_stop,
        "interrupting after BlockBoundary must emit StopPlayback"
    );

    // Dropping the conversation / stopping the task behaves cleanly with no duplicate pre-tool line.
    tokio::time::sleep(Duration::from_millis(250)).await;
    task.abort();
    let spoken = engine.spoken.lock().unwrap().clone();
    assert_eq!(
        spoken
            .iter()
            .filter(|s| s.as_str() == "I'm looking at your Friday.")
            .count(),
        1,
        "pre-tool sentence must be spoken exactly once, got {spoken:?}"
    );
    assert!(
        !spoken.iter().any(|s| s.contains("Unsaid tail")),
        "cancelled tail must not be spoken, got {spoken:?}"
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
    HoldHandshake,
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
                let mode = modes
                    .get(idx)
                    .copied()
                    .or_else(|| modes.last().copied())
                    .unwrap_or(ScriptMode::Normal);
                idx += 1;
                let mut rx = send_task.subscribe();
                let recv_log = Arc::clone(&recv_task);
                tokio::spawn(async move {
                    if matches!(mode, ScriptMode::HoldHandshake) {
                        let _held = stream;
                        let _ = rx.recv().await;
                        return;
                    }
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
                                    let mut created_resp = serde_json::Map::new();
                                    if val["response"]["conversation"] == "none" {
                                        created_resp.insert("conversation".into(), json!("none"));
                                    } else {
                                        created_resp
                                            .insert("conversation_id".into(), json!("conv_standin"));
                                    }
                                    if let Some(meta) = val["response"].get("metadata") {
                                        if !meta.is_null() {
                                            created_resp.insert("metadata".into(), meta.clone());
                                        }
                                    }
                                    for frame in [
                                        json!({
                                            "type": "response.created",
                                            "response": Value::Object(created_resp),
                                        }),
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
                                if frame["type"] == "__drop" {
                                    break;
                                }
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
    // The provider may enable interruption by default when it rejects turn_detection.
    standin
        .send
        .send(json!({"type": "response.created"}))
        .unwrap();
    let delta = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4800]);
    standin
        .send
        .send(json!({"type":"response.output_audio.delta","delta":delta}))
        .unwrap();
    until("minimal session speaking", || {
        conversations
            .list("owner-1")
            .iter()
            .any(|v| v.state == VoiceConversationState::Speaking)
    })
    .await;
    let before = standin.received("input_audio_buffer.append").len();
    conversations
        .push_audio("owner-1", &view.conversation_id, 5, &voiced_pcm_b64())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(standin.received("input_audio_buffer.append").len(), before);
    standin.send.send(json!({"type":"response.done"})).unwrap();
    until("speech sent when minimal session finishes replying", || {
        standin.received("input_audio_buffer.append").len() > before
    })
    .await;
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
    let watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    let mut mirror = conversations
        .subscribe_history_mirror("owner-1", &view.conversation_id)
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

    assert_eq!(
        reconnect_update["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
        false
    );
    // The first connection can already have spoken the handover acknowledgement.
    // Listen only for the detached answer, starting before we release the pane agent.
    let mut answer = watch.events.resubscribe();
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
        while !(saw_speaking && got_audio && got_caption) {
            match answer.recv().await {
                Ok(VoiceConversationFeedEvent::Audio { .. }) if saw_speaking => got_audio = true,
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

    while let Ok(event) = mirror.try_recv() {
        assert!(
            !matches!(
                event,
                VoiceConversationFeedEvent::Caption {
                    speaker: VoiceCaptionSpeaker::Voice,
                    ..
                }
            ),
            "detached answer already in the pane must not be stored twice"
        );
    }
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
async fn conversation_emits_reconnecting_state_recovers_and_ends_promptly_during_outage() {
    let dir = TestTempDir::new("conv-reconnecting-state");
    let standin = StandInRealtime::start(&[
        ScriptMode::Normal,
        ScriptMode::Normal,
        ScriptMode::HoldHandshake,
    ])
    .await;
    let sessions =
        DuplexSessionManager::with_test_config(Arc::new(TestKeys), Some(standin.url.clone()), 2, 4);
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::with_reconnect_backoffs(
        Arc::clone(&sessions),
        device,
        vec![Duration::from_millis(20)],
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
        "type": "response.output_audio.delta",
        "delta": base64::engine::general_purpose::STANDARD.encode(vec![1u8; 640]),
    }));
    let _ = standin.send.send(json!({ "type": "__drop" }));

    let mut saw_reconnecting = false;
    let mut saw_listening_after = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_listening_after {
        if let Ok(Ok(VoiceConversationFeedEvent::State { state })) =
            tokio::time::timeout(Duration::from_millis(200), watch.events.recv()).await
        {
            if state == VoiceConversationState::Reconnecting {
                saw_reconnecting = true;
            } else if saw_reconnecting && state == VoiceConversationState::Listening {
                saw_listening_after = true;
            }
        }
    }
    assert!(
        saw_reconnecting,
        "feed must emit Reconnecting state on drop"
    );
    assert!(
        saw_listening_after,
        "feed must leave Reconnecting and return to Listening once reconnected"
    );

    let _ = standin.send.send(json!({ "type": "__drop" }));
    until("entered reconnecting on second drop", || {
        conversations
            .list("owner-1")
            .first()
            .is_some_and(|v| v.state == VoiceConversationState::Reconnecting)
    })
    .await;

    let end_at = std::time::Instant::now();
    conversations
        .end("owner-1", &view.conversation_id, "user ended")
        .await
        .unwrap();
    assert!(
        end_at.elapsed() < Duration::from_secs(1),
        "ending Talk during outage took {:?}",
        end_at.elapsed()
    );
    assert!(conversations.list("owner-1").is_empty());
    assert_eq!(sessions.active_session_count(), 0);
}

struct Row2567TestKeys;

impl crate::voice_capabilities::VaultKeyResolver for Row2567TestKeys {
    fn resolve_key(
        &self,
        _owner_id: &str,
        _provider_id: &str,
        _vault: Option<&crate::config::UserCredentialVaultConfig>,
    ) -> Result<zeroize::Zeroizing<String>, DaemonError> {
        Ok(zeroize::Zeroizing::new("sk-row2567-test-key".to_owned()))
    }
}

struct Row2567NoopAgent;

impl crate::voice_capabilities::duplex::AgentToolInvoker for Row2567NoopAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> crate::voice_capabilities::duplex::BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(async { Ok("ok".to_owned()) })
    }
}

struct Row2567StandInRealtime {
    url: String,
    send: broadcast::Sender<serde_json::Value>,
    received: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl Row2567StandInRealtime {
    async fn start() -> Self {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (send, _) = broadcast::channel::<serde_json::Value>(64);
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
                                let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                                recv_log.lock().unwrap().push(val);
                            }
                            cmd = rx.recv() => {
                                let Ok(frame) = cmd else { break };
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

    fn received_all(&self) -> Vec<serde_json::Value> {
        self.received.lock().unwrap().clone()
    }

    fn received_type(&self, kind: &str) -> Vec<serde_json::Value> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v["type"].as_str() == Some(kind))
            .cloned()
            .collect()
    }
}

async fn wait_until(label: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("timed out waiting for: {label}");
}

#[tokio::test]
async fn row2567_talk_openai_noise_and_voice_never_stop_reply_real_sentence_answers_afterward_and_calls_unchanged(
) {
    use base64::Engine as _;
    use serde_json::{json, Value};

    use super::{NewConversation, VoiceConversations};
    use crate::device::{DeviceEnvironment, DeviceServices};
    use crate::voice_capabilities::duplex::{OpenAiRealtimeCodec, TurnEnd};
    use crate::voice_capabilities::DuplexSessionManager;

    let dir = TestTempDir::new("conv-row2567-main-openai");
    let standin = Row2567StandInRealtime::start().await;
    let sessions = DuplexSessionManager::with_test_config(
        Arc::new(Row2567TestKeys),
        Some(standin.url.clone()),
        2,
        4,
    );
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    device.set_own_screen_for_test();
    let conversations = VoiceConversations::new(sessions, Arc::clone(&device));
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: true,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Claude".into(),
            provider_id: "openai".into(),
            voice: Some("marin".into()),
            vault: None,
            invoker: Arc::new(Row2567NoopAgent),
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    wait_until("session.update received", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    // 1. Talk sends interrupt_response: false; Calls keep interrupt_response: true byte-for-byte.
    let talk_update = standin.received_type("session.update")[0].clone();
    assert_eq!(
        talk_update["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
        json!(false),
        "Talk must disable service-side interrupt_response"
    );
    assert_eq!(
        talk_update["session"]["audio"]["input"]["turn_detection"]["create_response"],
        json!(true),
        "Talk keeps create_response: true"
    );
    let talk_instructions = talk_update["session"]["instructions"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(
        !talk_instructions.contains("stop when the person talks"),
        "Talk instructions must not ask the voice to stop on speech/noise: {talk_instructions}"
    );
    for call_turn_end in [TurnEnd::Certain, TurnEnd::Early] {
        let calls_update: Value = serde_json::from_str(&OpenAiRealtimeCodec::session_update_frame(
            "marin",
            "Call prompt.",
            call_turn_end,
        ))
        .unwrap();
        assert_eq!(
            calls_update["session"]["audio"]["input"]["turn_detection"]["interrupt_response"],
            json!(true),
            "Calls ({call_turn_end:?}) must keep interrupt_response: true unchanged"
        );
    }

    // 2. While the agent is speaking, handling noise (rubbing/knocking), putting a second phone
    //    down, and wordless noise NEVER cancel the response, NEVER emit StopPlayback, and NEVER
    //    trigger a spurious response.create.
    let chunk_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4_800]);
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    tokio::time::sleep(Duration::from_millis(25)).await;

    for noise_transcript in ["", "..."] {
        let _ = standin
            .send
            .send(json!({ "type": "input_audio_buffer.speech_started" }));
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = standin
            .send
            .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
        let _ = standin.send.send(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": noise_transcript,
        }));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut stop_count = 0usize;
    let mut audio_count = 0usize;
    while let Ok(ev) = watch.events.try_recv() {
        match ev {
            VoiceConversationFeedEvent::StopPlayback => stop_count += 1,
            VoiceConversationFeedEvent::Audio { .. } => audio_count += 1,
            _ => {}
        }
    }
    assert_eq!(
        stop_count, 0,
        "noise during reply must NEVER emit StopPlayback"
    );
    assert_eq!(
        audio_count, 2,
        "all audio chunks of reply must play uninterrupted"
    );
    assert!(
        standin.received_type("response.cancel").is_empty(),
        "Talk must NEVER send response.cancel on noise/speech"
    );
    assert!(
        standin.received_type("response.create").is_empty(),
        "wordless noise during reply must NEVER trigger a follow-up response.create"
    );

    // 3. Real sentence spoken DURING an active reply lets the reply finish without StopPlayback,
    //    and when the service does not auto-create a response on response.done, the kernel sends
    //    exactly one response.create afterwards so the spoken sentence is heard and answered.
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "Check my evening train too.",
    }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    let _ = standin.send.send(json!({ "type": "response.done" }));

    wait_until(
        "kernel triggers response.create after reply finishes for spoken follow-up",
        || standin.received_type("response.create").len() == 1,
    )
    .await;
    while let Ok(ev) = watch.events.try_recv() {
        if matches!(ev, VoiceConversationFeedEvent::StopPlayback) {
            stop_count += 1;
        }
    }
    assert_eq!(
        stop_count, 0,
        "real speech during reply must still let reply finish without StopPlayback"
    );
    assert!(standin.received_type("response.cancel").is_empty());

    // 4. Late input transcription completing AFTER the corresponding response starts (including
    //    when noise also occurs during the reply, and after an automatically started follow-up)
    //    must NEVER trigger an unsolicited response.create.
    // 4a. First question commits item_u1, response.created starts answering it, then noise occurs
    //     (item_noise) AND item_u1's transcription finishes late during that same reply.
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "input_audio_buffer.committed",
        "item_id": "item_u1",
    }));
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "input_audio_buffer.committed",
        "item_id": "item_noise",
    }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "item_id": "item_u1",
        "transcript": "What time is my flight?",
    }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.failed",
        "item_id": "item_noise",
        "error": { "message": "unclear" },
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        standin.received_type("response.create").len(),
        1,
        "late transcript for already-served item_u1 (even with concurrent noise) must not request a second reply"
    );

    // 4b. Late transcription without item_id when no speech happened during the reply must not request a second reply.
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "transcript": "How is traffic?",
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        standin.received_type("response.create").len(),
        1,
        "late transcript without item_id and with no speech during reply must not request a second reply"
    );

    // 4c. Follow-up spoken during reply commits item_u2, provider auto-starts the next response
    //     immediately after response.done, and item_u2's transcription completes AFTER that
    //     automatically started follow-up response has already begun: zero duplicate response.create.
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "input_audio_buffer.committed",
        "item_id": "item_u2",
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "item_id": "item_u2",
        "transcript": "And the weather.",
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        standin.received_type("response.create").len(),
        1,
        "must not send duplicate response.create when follow-up transcription completes after auto-started response"
    );

    // 4d. Genuine follow-up item_u3 spoken during reply whose transcription arrives AFTER response.done
    //     (with no auto-started response) still triggers exactly one response.create.
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "input_audio_buffer.committed",
        "item_id": "item_u3",
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "item_id": "item_u3",
        "transcript": "Remind me at seven.",
    }));
    wait_until(
        "post-reply transcript for genuinely unserved item_u3 triggers one response.create",
        || standin.received_type("response.create").len() == 2,
    )
    .await;
    // Once the requested follow-up response starts and finishes, no further response.create fires.
    let _ = standin.send.send(json!({ "type": "response.created" }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(standin.received_type("response.create").len(), 2);

    // 5. Mute (set_speaker(false)) still stops playback immediately, and Power/screen lock ends Talk.
    conversations
        .set_speaker("owner-1", &view.conversation_id, false)
        .unwrap();
    let mut saw_mute_stop = false;
    while let Ok(ev) = watch.events.try_recv() {
        if matches!(ev, VoiceConversationFeedEvent::StopPlayback) {
            saw_mute_stop = true;
        }
    }
    assert!(
        saw_mute_stop,
        "mute must still emit StopPlayback immediately"
    );

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    {
        device.lock_to_talk().await;
        assert!(
            device.is_locked(),
            "Power/screen lock must engage on a device with a screen"
        );
        wait_until("screen lock / Power ends device-screen Talk", || {
            conversations.list("owner-1").is_empty()
        })
        .await;
    }
}

#[tokio::test]
async fn row2567_talk_gemini_sets_no_interruption_ignores_interrupted_and_preserves_calls_setup() {
    use base64::Engine as _;
    use serde_json::{json, Value};

    use super::{NewConversation, VoiceConversations};
    use crate::device::{DeviceEnvironment, DeviceServices};
    use crate::voice_capabilities::gemini_live::{
        GeminiLiveCodec, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    };
    use crate::voice_capabilities::DuplexSessionManager;

    let dir = TestTempDir::new("conv-row2567-main-gemini");
    let standin = Row2567StandInRealtime::start().await;
    let sessions = DuplexSessionManager::with_test_config(
        Arc::new(Row2567TestKeys),
        Some(standin.url.clone()),
        2,
        4,
    );
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    let conversations = VoiceConversations::new(sessions, device);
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
            invoker: Arc::new(Row2567NoopAgent),
        })
        .await
        .unwrap();
    let mut watch = conversations
        .watch("owner-1", &view.conversation_id)
        .unwrap();
    wait_until("gemini setup frame received", || {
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
    assert_eq!(
        setup["setup"]["realtimeInputConfig"]["activityHandling"],
        json!("NO_INTERRUPTION"),
        "Talk on Gemini Live must set activityHandling: NO_INTERRUPTION"
    );

    // Calls' default Gemini Live setup frame must omit activityHandling (byte-for-byte unchanged).
    let calls_setup: Value = serde_json::from_str(&GeminiLiveCodec::setup_frame(
        GEMINI_LIVE_DEFAULT_MODEL,
        GEMINI_LIVE_DEFAULT_VOICE,
        "Call prompt.",
    ))
    .unwrap();
    assert!(
        calls_setup["setup"]["realtimeInputConfig"]
            .get("activityHandling")
            .is_none(),
        "Calls Gemini setup must stay byte-for-byte unchanged (no activityHandling override)"
    );

    let pcm_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x20u8; 4_800]);
    let _ = standin.send.send(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [{ "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": pcm_b64 } }]
            }
        }
    }));
    let _ = standin
        .send
        .send(json!({ "serverContent": { "interrupted": true } }));
    let _ = standin.send.send(json!({
        "serverContent": {
            "modelTurn": {
                "parts": [{ "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": pcm_b64 } }]
            },
            "turnComplete": true
        }
    }));
    tokio::time::sleep(Duration::from_millis(120)).await;

    let mut stop_count = 0usize;
    let mut audio_count = 0usize;
    while let Ok(ev) = watch.events.try_recv() {
        match ev {
            VoiceConversationFeedEvent::StopPlayback => stop_count += 1,
            VoiceConversationFeedEvent::Audio { .. } => audio_count += 1,
            _ => {}
        }
    }
    assert_eq!(
        stop_count, 0,
        "Gemini interrupted event must not emit StopPlayback in Talk"
    );
    assert_eq!(
        audio_count, 2,
        "all Gemini reply audio chunks must play uninterrupted"
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[test]
fn pump_actions_binds_readback_to_next_response_and_preserves_in_flight_direct_reply() {
    let shared = Shared::new(
        "conv-readback-overlap",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    );
    let mut mirror = shared.history_mirror.subscribe();
    let mut replies = super::TalkReplies::default();

    // 1) Direct response starts; slow agent completes mid-response; direct transcript must still
    //    mirror, and the subsequent numbered readback response must be suppressed.
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseStarted));
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_1".to_owned(),
            prompt: "Run audit".to_owned(),
            reply: "Audit passed.".to_owned(),
            stored_in_pane: true,
            readback_id: Some(1),
        },
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Noon is twelve.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 1 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Audit passed.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // 2) Barge-in after AgentToolCompleted before ReadbackResponseStarted must not lose pending readback.
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_2".to_owned(),
            prompt: "Check stock".to_owned(),
            reply: "In stock.".to_owned(),
            stored_in_pane: true,
            readback_id: Some(2),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::CallerSpeechStarted));
    replies.apply(&shared, DuplexAction::StopPlayback);
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 2 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "In stock.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // 3) Spoken-only outcome (stored_in_pane = false) mirrors into pane history.
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_3".to_owned(),
            prompt: "Deploy".to_owned(),
            reply: "The agent stopped without an answer.".to_owned(),
            stored_in_pane: false,
            readback_id: None,
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseStarted));
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "The agent stopped without an answer.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    let mut mirrored_voice = Vec::new();
    while let Ok(event) = mirror.try_recv() {
        if let VoiceConversationFeedEvent::Caption {
            speaker: VoiceCaptionSpeaker::Voice,
            text,
            ..
        } = event
        {
            mirrored_voice.push(text);
        }
    }
    assert_eq!(
        mirrored_voice,
        vec![
            "Noon is twelve.".to_owned(),
            "The agent stopped without an answer.".to_owned(),
        ],
        "in-flight direct reply and spoken-only failure mirror once; both readbacks are suppressed"
    );
}

async fn pump_actions(mut actions: broadcast::Receiver<DuplexAction>, shared: Arc<Shared>) {
    pump_session_actions(&mut super::TalkReplies::default(), &mut actions, &shared).await;
}

async fn pump_session_actions(
    replies: &mut super::TalkReplies,
    actions: &mut broadcast::Receiver<DuplexAction>,
    shared: &Shared,
) -> String {
    let reason = loop {
        match actions.recv().await {
            Ok(DuplexAction::Closed { reason }) => break reason.unwrap_or_default(),
            Ok(action) => replies.apply(shared, action),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break "closed".to_owned(),
        }
    };
    replies.end_playback(shared);
    reason
}

fn live_shared(id: &str) -> Arc<Shared> {
    Shared::new(
        id,
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    )
}

fn drain_feed(
    feed: &mut broadcast::Receiver<VoiceConversationFeedEvent>,
) -> Vec<VoiceConversationFeedEvent> {
    let mut events = Vec::new();
    while let Ok(event) = feed.try_recv() {
        events.push(event);
    }
    events
}

#[tokio::test]
async fn mid_reply_closed_action_stops_playback_and_leaves_speaking() {
    let shared = live_shared("conv-mid-reply-closed");
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(actions_rx, shared.clone()));

    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0x11u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = actions_tx.send(DuplexAction::Closed {
        reason: Some("The voice connection dropped.".to_owned()),
    });
    pump.await.expect("pump finishes on Closed");

    assert_eq!(shared.view().state, VoiceConversationState::Listening);
    let events = drain_feed(&mut feed);
    let speaking = events
        .iter()
        .position(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Speaking
                }
            )
        })
        .expect("Speaking emitted on PlayAudio");
    let stop = events
        .iter()
        .position(|e| matches!(e, VoiceConversationFeedEvent::StopPlayback))
        .expect("StopPlayback emitted on mid-reply Closed");
    let listening = events
        .iter()
        .position(|e| {
            matches!(
                e,
                VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Listening
                }
            )
        })
        .expect("Listening emitted on mid-reply Closed");
    assert!(
        speaking < stop && stop < listening,
        "expected Speaking -> StopPlayback -> Listening, got {events:?}"
    );
}

#[test]
fn row2505_conversation_instructions_keep_simple_questions_on_voice_and_preserve_no_barge_in() {
    let instructions = super::conversation_instructions("Sol");
    assert!(
        instructions.contains("Answer simple questions")
            && instructions.contains("without calling any tool"),
        "simple questions must stay on live voice without handing over: {instructions}"
    );
    assert!(
        instructions.contains("person's language")
            && instructions.contains("without claiming any result"),
        "handover must announce briefly in the person's language without claiming a result: {instructions}"
    );
    assert!(
        !instructions.contains("asks for anything"),
        "must not tell the voice to hand over every question: {instructions}"
    );
    assert!(
        !instructions.contains("stop when the person talks"),
        "must preserve #4661 no-barge-in instruction: {instructions}"
    );
}

#[tokio::test]
async fn mid_reply_channel_drop_stops_playback_and_leaves_speaking() {
    let shared = live_shared("conv-mid-reply-recv-closed");
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(actions_rx, shared.clone()));

    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0x11u8; 320],
        sample_rate_hz: 24_000,
    });
    drop(actions_tx);
    pump.await.expect("pump finishes on RecvError::Closed");

    assert_eq!(shared.view().state, VoiceConversationState::Listening);
    let events = drain_feed(&mut feed);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, VoiceConversationFeedEvent::StopPlayback)),
        "expected StopPlayback on RecvError::Closed: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            VoiceConversationFeedEvent::State {
                state: VoiceConversationState::Listening
            }
        )),
        "expected Listening on RecvError::Closed: {events:?}"
    );
}

#[tokio::test]
async fn mid_reply_drop_followed_by_reconnected_session_emits_fresh_speaking() {
    let shared = live_shared("conv-mid-reply-reconnect");
    let mut feed = shared.feed.subscribe();
    let mut replies = super::TalkReplies::default();

    // Connection 1 begins speaking, then drops mid-reply before ResponseFinished.
    let (tx1, mut rx1) = broadcast::channel(16);
    let _ = tx1.send(DuplexAction::PlayAudio {
        pcm: vec![0x22u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = tx1.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "Interrupted answer".to_owned(),
    });
    let _ = tx1.send(DuplexAction::Closed {
        reason: Some("connection reset".to_owned()),
    });
    let reason1 = pump_session_actions(&mut replies, &mut rx1, &shared).await;
    assert_eq!(reason1, "connection reset");
    assert_eq!(shared.view().state, VoiceConversationState::Listening);

    // Connection 2 reconnects on the same conversation and plays the next reply.
    let (tx2, mut rx2) = broadcast::channel(16);
    let _ = tx2.send(DuplexAction::PlayAudio {
        pcm: vec![0x33u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = tx2.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "Fresh answer.".to_owned(),
    });
    let _ = tx2.send(DuplexAction::Mark(DuplexMark::ResponseFinished));
    drop(tx2);
    let _ = pump_session_actions(&mut replies, &mut rx2, &shared).await;

    let events = drain_feed(&mut feed);
    let states: Vec<VoiceConversationState> = events
        .iter()
        .filter_map(|e| match e {
            VoiceConversationFeedEvent::State { state } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        vec![
            VoiceConversationState::Speaking,
            VoiceConversationState::Listening,
            VoiceConversationState::Speaking,
            VoiceConversationState::Listening,
        ],
        "reconnect after mid-reply drop must leave Speaking and emit a fresh State::Speaking on conn 2: {events:?}"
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
            (0, "Interrupted answer".to_owned()),
            (1, "Fresh answer.".to_owned()),
        ],
        "mid-reply drop must close the interrupted caption line before conn 2 speaks"
    );
}

#[tokio::test]
async fn reply_dropped_leaves_speaking_and_next_reply_emits_speaking() {
    let shared = live_shared("conv-reply-dropped");
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(actions_rx, shared.clone()));

    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0x44u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = actions_tx.send(DuplexAction::ReplyDropped(ReplyUsage::default()));
    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0x55u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = actions_tx.send(DuplexAction::Mark(DuplexMark::ResponseFinished));
    drop(actions_tx);
    pump.await.expect("pump finishes");

    let events = drain_feed(&mut feed);
    let states: Vec<VoiceConversationState> = events
        .iter()
        .filter_map(|e| match e {
            VoiceConversationFeedEvent::State { state } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        vec![
            VoiceConversationState::Speaking,
            VoiceConversationState::Listening,
            VoiceConversationState::Speaking,
            VoiceConversationState::Listening,
        ],
        "ReplyDropped must leave Speaking so the next reply emits State::Speaking: {events:?}"
    );
}

#[tokio::test]
async fn mid_reply_drop_preserves_thinking_while_agent_tool_is_running() {
    let shared = live_shared("conv-thinking-drop");
    shared.set_state(VoiceConversationState::Thinking);
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(actions_rx, shared.clone()));

    let _ = actions_tx.send(DuplexAction::Closed {
        reason: Some("transient drop".to_owned()),
    });
    pump.await.expect("pump finishes");

    assert_eq!(shared.view().state, VoiceConversationState::Thinking);
    let events = drain_feed(&mut feed);
    assert!(
        events.is_empty(),
        "dropping while Thinking must not clobber Thinking with Listening: {events:?}"
    );
}

#[tokio::test]
async fn read_aloud_closed_mid_reply_stops_playback_and_leaves_speaking() {
    let (_tmp, voice, _engine) = test_voice_service(Duration::from_millis(80));
    let (replies_tx, replies_rx) = broadcast::channel(16);
    let shared = Shared::new(
        "read-aloud-drop",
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
        "read-aloud-drop".to_owned(),
        "owner-1".to_owned(),
        voice.clone(),
        None,
        replies_rx,
        shared.clone(),
    ));

    let _ = replies_tx.send(crate::voice::replies::ReplyText::chunk(
        Some("m1".to_owned()),
        "First sentence. Second sentence.".to_owned(),
        false,
    ));
    // Wait until synthesis enters Speaking, then drop the replies channel mid-reply.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                feed.recv().await,
                Ok(VoiceConversationFeedEvent::State {
                    state: VoiceConversationState::Speaking
                })
            ) {
                break;
            }
        }
    })
    .await
    .expect("read_aloud entered Speaking");
    drop(replies_tx);
    task.await.expect("read_aloud exits on closed channel");

    assert_eq!(shared.view().state, VoiceConversationState::Listening);
    let events = drain_feed(&mut feed);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, VoiceConversationFeedEvent::StopPlayback)),
        "read_aloud must emit StopPlayback when channel closes mid-reply: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            VoiceConversationFeedEvent::State {
                state: VoiceConversationState::Listening
            }
        )),
        "read_aloud must emit Listening when channel closes mid-reply: {events:?}"
    );
}

mod phone_v013_tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::device::{DeviceEnvironment, DeviceServices};
    use crate::voice::conversation::{
        conversation_instructions, NewConversation, VoiceConversations,
    };
    use crate::voice_capabilities::duplex::{OpenAiRealtimeCodec, TurnEnd};
    use crate::voice_capabilities::gemini_live::{
        GeminiLiveCodec, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    };
    use crate::voice_capabilities::DuplexSessionManager;

    #[tokio::test]
    async fn phone_v013_talk_waits_for_page_audio_playout_before_listening() {
        let dir = TestTempDir::new("conv-v013-playout-listening");
        let standin = Row2567StandInRealtime::start().await;
        let sessions = DuplexSessionManager::with_test_config(
            Arc::new(Row2567TestKeys),
            Some(standin.url.clone()),
            2,
            4,
        );
        let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
            dir.path(),
        )));
        let conversations = VoiceConversations::new(sessions, device);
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
                invoker: Arc::new(Row2567NoopAgent),
            })
            .await
            .unwrap();
        let _watch = conversations
            .watch("owner-1", &view.conversation_id)
            .unwrap();
        wait_until("session.update received", || {
            !standin.received_type("session.update").is_empty()
        })
        .await;

        // 600 ms of 24 kHz mono PCM16 (28_800 bytes) followed immediately by response.done.
        let pcm_600ms = base64::engine::general_purpose::STANDARD.encode(vec![0x12u8; 28_800]);
        let started = tokio::time::Instant::now();
        let _ = standin.send.send(json!({ "type": "response.created" }));
        let _ = standin
            .send
            .send(json!({ "type": "response.output_audio.delta", "delta": pcm_600ms }));
        let _ = standin.send.send(json!({ "type": "response.done" }));

        tokio::time::sleep(Duration::from_millis(200)).await;
        let mid_state = conversations
            .list("owner-1")
            .into_iter()
            .find(|v| v.conversation_id == view.conversation_id)
            .expect("conversation still open")
            .state;
        assert_eq!(
            mid_state,
            VoiceConversationState::Speaking,
            "Talk must stay Speaking while 600ms page audio is still playing out"
        );

        wait_until("Talk returns to Listening once playout completes", || {
            conversations
                .list("owner-1")
                .into_iter()
                .find(|v| v.conversation_id == view.conversation_id)
                .is_some_and(|v| v.state == VoiceConversationState::Listening)
        })
        .await;
        assert!(
            started.elapsed() >= Duration::from_millis(550),
            "Talk returned to Listening too early ({:?}) before 600ms audio finished",
            started.elapsed()
        );

        conversations
            .end("owner-1", &view.conversation_id, "done")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn phone_v013_muting_speaker_releases_playout_hold_immediately() {
        let dir = TestTempDir::new("conv-v013-playout-mute");
        let standin = Row2567StandInRealtime::start().await;
        let sessions = DuplexSessionManager::with_test_config(
            Arc::new(Row2567TestKeys),
            Some(standin.url.clone()),
            2,
            4,
        );
        let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
            dir.path(),
        )));
        let conversations = VoiceConversations::new(sessions, device);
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
                invoker: Arc::new(Row2567NoopAgent),
            })
            .await
            .unwrap();
        let _watch = conversations
            .watch("owner-1", &view.conversation_id)
            .unwrap();
        wait_until("session.update received", || {
            !standin.received_type("session.update").is_empty()
        })
        .await;

        // 900 ms of 24 kHz mono PCM16 (43_200 bytes) followed immediately by response.done.
        let pcm_900ms = base64::engine::general_purpose::STANDARD.encode(vec![0x14u8; 43_200]);
        let _ = standin.send.send(json!({ "type": "response.created" }));
        let _ = standin
            .send
            .send(json!({ "type": "response.output_audio.delta", "delta": pcm_900ms }));
        let _ = standin.send.send(json!({ "type": "response.done" }));

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            conversations.list("owner-1")[0].state,
            VoiceConversationState::Speaking,
            "Talk must stay Speaking while 900ms audio is still sounding"
        );

        let muted_at = tokio::time::Instant::now();
        conversations
            .set_speaker("owner-1", &view.conversation_id, false)
            .unwrap();
        wait_until("muting speaker leaves Speaking at once", || {
            conversations
                .list("owner-1")
                .into_iter()
                .find(|v| v.conversation_id == view.conversation_id)
                .is_some_and(|v| v.state == VoiceConversationState::Listening)
        })
        .await;
        assert!(
            muted_at.elapsed() < Duration::from_millis(300),
            "muting speaker waited {:?} instead of releasing playout hold immediately",
            muted_at.elapsed()
        );

        conversations
            .end("owner-1", &view.conversation_id, "done")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn phone_v013_queued_followup_answer_waits_until_page_audio_finishes() {
        let dir = TestTempDir::new("conv-v013-playout-next-answer");
        let standin = Row2567StandInRealtime::start().await;
        let sessions = DuplexSessionManager::with_test_config(
            Arc::new(Row2567TestKeys),
            Some(standin.url.clone()),
            2,
            4,
        );
        let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
            dir.path(),
        )));
        let conversations = VoiceConversations::new(sessions, device);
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
                invoker: Arc::new(Row2567NoopAgent),
            })
            .await
            .unwrap();
        let _watch = conversations
            .watch("owner-1", &view.conversation_id)
            .unwrap();
        wait_until("session.update received", || {
            !standin.received_type("session.update").is_empty()
        })
        .await;

        // 850 ms of 24 kHz mono PCM16 (40_800 bytes), plus a spoken follow-up committed mid-reply.
        let pcm_850ms = base64::engine::general_purpose::STANDARD.encode(vec![0x16u8; 40_800]);
        let started = tokio::time::Instant::now();
        let _ = standin.send.send(json!({ "type": "response.created" }));
        let _ = standin
            .send
            .send(json!({ "type": "response.output_audio.delta", "delta": pcm_850ms }));
        let _ = standin
            .send
            .send(json!({ "type": "input_audio_buffer.speech_started" }));
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = standin
            .send
            .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
        let _ = standin.send.send(json!({
            "type": "input_audio_buffer.committed",
            "item_id": "item_followup_1",
        }));
        let _ = standin.send.send(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "item_id": "item_followup_1",
            "transcript": "And what about tomorrow?",
        }));
        let _ = standin.send.send(json!({ "type": "response.done" }));

        // Past POST_REPLY_USER_TURN_QUIET (350ms), but still well inside the 850ms playout window.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            standin.received_type("response.create").is_empty(),
            "next answer must wait until page audio finishes sounding (triggered early at {:?})",
            started.elapsed()
        );

        wait_until("next answer starts once page audio finishes", || {
            standin.received_type("response.create").len() == 1
        })
        .await;
        assert!(
            started.elapsed() >= Duration::from_millis(800),
            "response.create fired too early ({:?}) before 850ms audio finished",
            started.elapsed()
        );

        conversations
            .end("owner-1", &view.conversation_id, "done")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn phone_v013_talk_answers_directly_and_separates_tool_description_from_calls() {
        let prompt = conversation_instructions("Claude");
        let lower = prompt.to_ascii_lowercase();
        assert!(
            lower.contains("answer simple questions") && lower.contains("without calling any tool"),
            "Talk instructions must tell the voice to answer simple questions directly: {prompt}"
        );
        assert!(
            prompt.contains("placing a phone call")
                && prompt.contains("without asking to confirm first"),
            "Talk instructions must preserve phone-call confirmation wording: {prompt}"
        );
        assert!(
        !lower.contains("stop when the person talks") && !lower.contains("asks for anything"),
        "Talk instructions must keep no-barge-in and avoid blanket 'asks for anything': {prompt}"
    );

        // OpenAI Talk session sends a Talk-specific tool description separate from Calls.
        let dir_oai = TestTempDir::new("conv-v013-tool-desc-oai");
        let standin_oai = Row2567StandInRealtime::start().await;
        let sessions_oai = DuplexSessionManager::with_test_config(
            Arc::new(Row2567TestKeys),
            Some(standin_oai.url.clone()),
            2,
            4,
        );
        let device_oai = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
            dir_oai.path(),
        )));
        let conversations_oai = VoiceConversations::new(sessions_oai, device_oai);
        let view_oai = conversations_oai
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
                invoker: Arc::new(Row2567NoopAgent),
            })
            .await
            .unwrap();
        wait_until("openai session.update received", || {
            !standin_oai.received_type("session.update").is_empty()
        })
        .await;
        let oai_update = standin_oai.received_type("session.update")[0].clone();
        let oai_talk_tool_desc = oai_update["session"]["tools"][0]["description"]
            .as_str()
            .unwrap_or_default();
        let oai_calls_frame: Value = serde_json::from_str(
            &OpenAiRealtimeCodec::session_update_frame("marin", "Call prompt.", TurnEnd::Certain),
        )
        .unwrap();
        let oai_calls_tool_desc = oai_calls_frame["session"]["tools"][0]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            oai_talk_tool_desc.contains("Do NOT call for general questions"),
            "OpenAI Talk tool description must exclude general questions: {oai_talk_tool_desc}"
        );
        assert_eq!(
        oai_calls_tool_desc,
        "Ask the focused Chariox agent to inspect files, run commands, or answer a technical question.",
        "OpenAI Calls tool description must stay byte-for-byte unchanged"
    );
        assert_ne!(oai_talk_tool_desc, oai_calls_tool_desc);
        conversations_oai
            .end("owner-1", &view_oai.conversation_id, "done")
            .await
            .unwrap();

        // Gemini Live Talk session also sends the Talk-specific tool description while Calls stay unchanged.
        let dir_gem = TestTempDir::new("conv-v013-tool-desc-gemini");
        let standin_gem = Row2567StandInRealtime::start().await;
        let sessions_gem = DuplexSessionManager::with_test_config(
            Arc::new(Row2567TestKeys),
            Some(standin_gem.url.clone()),
            2,
            4,
        );
        let device_gem = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
            dir_gem.path(),
        )));
        let conversations_gem = VoiceConversations::new(sessions_gem, device_gem);
        let view_gem = conversations_gem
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
                invoker: Arc::new(Row2567NoopAgent),
            })
            .await
            .unwrap();
        wait_until("gemini setup received", || {
            standin_gem
                .received_all()
                .iter()
                .any(|v| v.get("setup").is_some())
        })
        .await;
        let gem_setup = standin_gem
            .received_all()
            .into_iter()
            .find(|v| v.get("setup").is_some())
            .unwrap();
        let gem_talk_tool_desc = gem_setup["setup"]["tools"][0]["functionDeclarations"][0]
            ["description"]
            .as_str()
            .unwrap_or_default();
        let gem_calls_frame: Value = serde_json::from_str(&GeminiLiveCodec::setup_frame(
            GEMINI_LIVE_DEFAULT_MODEL,
            GEMINI_LIVE_DEFAULT_VOICE,
            "Call prompt.",
        ))
        .unwrap();
        let gem_calls_tool_desc = gem_calls_frame["setup"]["tools"][0]["functionDeclarations"][0]
            ["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            gem_talk_tool_desc.contains("Do NOT call for general questions"),
            "Gemini Talk tool description must exclude general questions: {gem_talk_tool_desc}"
        );
        assert_eq!(
        gem_calls_tool_desc,
        "Ask the supervising Chariox agent to inspect files, run commands, check context, or make a decision.",
        "Gemini Calls tool description must stay byte-for-byte unchanged"
    );
        assert_ne!(gem_talk_tool_desc, gem_calls_tool_desc);
        conversations_gem
            .end("owner-1", &view_gem.conversation_id, "done")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn row2505_talk_out_of_band_streamed_sentences_preserve_pending_user_followup() {
    use base64::Engine as _;
    use serde_json::{json, Value};

    use super::{NewConversation, VoiceConversations};
    use crate::device::{DeviceEnvironment, DeviceServices};
    use crate::voice_capabilities::duplex::{
        AgentToolInvoker, BoxFuture, ToolInvocationOutcome, DUPLEX_AGENT_TOOL_NAME,
    };
    use crate::voice_capabilities::DuplexSessionManager;

    struct Row2505StreamingAgent {
        sentences: Vec<String>,
        release_tail: Arc<tokio::sync::Notify>,
    }

    impl AgentToolInvoker for Row2505StreamingAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let reply = self.sentences.join(" ");
            Box::pin(async move { Ok(reply) })
        }

        fn invoke_agent_streaming<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
            on_sentence: tokio::sync::mpsc::UnboundedSender<String>,
        ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
            let sentences = self.sentences.clone();
            let release_tail = Arc::clone(&self.release_tail);
            Box::pin(async move {
                if let Some(first) = sentences.first() {
                    let _ = on_sentence.send(first.clone());
                }
                release_tail.notified().await;
                for sentence in sentences.iter().skip(1) {
                    let _ = on_sentence.send(sentence.clone());
                }
                Ok(ToolInvocationOutcome {
                    reply: sentences.join(" "),
                    streamed_all: true,
                    stored_in_pane: true,
                })
            })
        }
    }

    let is_out_of_band = |frame: &Value| {
        frame
            .get("response")
            .and_then(|r| r.get("conversation"))
            .and_then(Value::as_str)
            == Some("none")
    };

    let dir = TestTempDir::new("conv-row2505-oob-followup");
    let standin = Row2567StandInRealtime::start().await;
    let release_tail = Arc::new(tokio::sync::Notify::new());
    let invoker = Arc::new(Row2505StreamingAgent {
        sentences: vec![
            "Your dentist appointment is at nine in the morning.".to_owned(),
            "Your afternoon is open after two.".to_owned(),
        ],
        release_tail: Arc::clone(&release_tail),
    });
    let sessions = DuplexSessionManager::with_test_config(
        Arc::new(Row2567TestKeys),
        Some(standin.url.clone()),
        2,
        4,
    );
    let device = Arc::new(DeviceServices::new(DeviceEnvironment::without_buses(
        dir.path(),
    )));
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    device.set_own_screen_for_test();
    let conversations = VoiceConversations::new(sessions, Arc::clone(&device));
    let view = conversations
        .start(NewConversation {
            owner_id: "owner-1".into(),
            from_device_screen: true,
            target: VoiceConversationTarget {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
            },
            agent_name: "Sol".into(),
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
    wait_until("session.update received", || {
        !standin.received_type("session.update").is_empty()
    })
    .await;

    let chunk_b64 = base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4_800]);

    // 1. Live voice speaks a brief handover and calls ask_chariox_agent.
    let _ = standin.send.send(json!({
        "type": "response.created",
        "response": { "id": "resp_handover", "conversation_id": "conv_1" }
    }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    let _ = standin.send.send(json!({
        "type": "response.function_call_arguments.done",
        "call_id": "call_r2505_1",
        "name": DUPLEX_AGENT_TOOL_NAME,
        "arguments": r#"{"prompt":"Check my appointments for tomorrow."}"#,
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));

    // 2. Out-of-band sentence 1 starts speaking.
    wait_until("out-of-band sentence 1 requested", || {
        standin.received_type("response.create").iter().any(|f| {
            is_out_of_band(f)
                && f["response"]["instructions"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("Your dentist appointment is at nine in the morning.")
        })
    })
    .await;
    let _ = standin.send.send(json!({
        "type": "response.created",
        "response": { "id": "resp_oob_s1", "conversation_id": null }
    }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 3. While sentence 1 is speaking:
    //    (a) sentence 2 arrives and the tool completes with streamed_all = true, and
    //    (b) the person speaks a new follow-up request ("Also check the evening train to Lyon.").
    release_tail.notify_one();
    wait_until("tool output recorded without extra response.create", || {
        standin
            .received_type("conversation.item.create")
            .iter()
            .any(|f| f["item"]["call_id"] == "call_r2505_1")
    })
    .await;
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }));
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = standin
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }));
    let _ = standin.send.send(json!({
        "type": "input_audio_buffer.committed",
        "item_id": "item_followup_train",
    }));
    let _ = standin.send.send(json!({
        "type": "conversation.item.input_audio_transcription.completed",
        "item_id": "item_followup_train",
        "transcript": "Also check the evening train to Lyon.",
    }));
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 4. Sentence 1 finishes and the manager immediately starts queued out-of-band sentence 2.
    let _ = standin.send.send(json!({ "type": "response.done" }));
    wait_until("out-of-band sentence 2 requested", || {
        standin.received_type("response.create").iter().any(|f| {
            is_out_of_band(f)
                && f["response"]["instructions"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("Your afternoon is open after two.")
        })
    })
    .await;
    let _ = standin.send.send(json!({
        "type": "response.created",
        "response": { "id": "resp_oob_s2", "conversation_id": null }
    }));
    let _ = standin
        .send
        .send(json!({ "type": "response.output_audio.delta", "delta": chunk_b64 }));
    let _ = standin.send.send(json!({ "type": "response.done" }));

    // 5. Out-of-band sentence 2 only read the previous answer; it MUST NOT clear the pending
    //    follow-up turn. After sentence 2 finishes and the quiet grace elapses, the kernel must
    //    send exactly one in-band response.create to answer "Also check the evening train to Lyon.".
    wait_until(
        "in-band response.create requested after out-of-band sentence 2 for pending user follow-up",
        || {
            standin
                .received_type("response.create")
                .iter()
                .filter(|f| !is_out_of_band(f))
                .count()
                == 1
        },
    )
    .await;

    let mut stop_count = 0usize;
    while let Ok(ev) = watch.events.try_recv() {
        if matches!(ev, VoiceConversationFeedEvent::StopPlayback) {
            stop_count += 1;
        }
    }
    assert_eq!(
        stop_count, 0,
        "speech during streamed sentence 1 must not interrupt playback"
    );
    assert!(
        standin.received_type("response.cancel").is_empty(),
        "speech during streamed sentence 1 must not cancel streamed playback"
    );

    // 6. Once the real in-band follow-up response starts and finishes, it MUST mark the follow-up
    //    served so no duplicate in-band response.create is sent.
    let _ = standin.send.send(json!({
        "type": "response.created",
        "response": { "id": "resp_inband_followup", "conversation_id": "conv_1" }
    }));
    let _ = standin.send.send(json!({ "type": "response.done" }));
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        standin
            .received_type("response.create")
            .iter()
            .filter(|f| !is_out_of_band(f))
            .count(),
        1,
        "in-band follow-up response must settle the pending turn without triggering a second response.create"
    );

    conversations
        .end("owner-1", &view.conversation_id, "done")
        .await
        .unwrap();
}

#[test]
fn row_2521_overlapping_stored_agent_readbacks_do_not_mirror_twice() {
    let shared = Shared::new(
        "conv-row-2521-readback",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    );
    let mut mirror = shared.history_mirror.subscribe();
    let mut feed = shared.feed.subscribe();
    let mut replies = super::TalkReplies::default();

    // Two pane-stored agent answers complete before either readback starts, AND an intervening
    // direct in-band reply arrives before the late readbacks (which also arrive out of order).
    // Neither readback may mirror into pane history, the intervening direct reply must still
    // mirror once, and every caption still reaches the live watch feed.
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_1".to_owned(),
            prompt: "Check the calendar".to_owned(),
            reply: "Your dentist appointment is at ten.".to_owned(),
            stored_in_pane: true,
            readback_id: Some(1),
        },
    );
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_2".to_owned(),
            prompt: "Check the train".to_owned(),
            reply: "The next train leaves at four fifteen.".to_owned(),
            stored_in_pane: true,
            readback_id: Some(2),
        },
    );

    // Intervening direct in-band reply (no readback_id): must mirror and must NOT steal #1 or #2.
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseStarted));
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Noon is twelve.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // Late readback 2 arrives first: must be suppressed from pane history.
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 2 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "The next train leaves at four fifteen.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // Late readback 1 arrives second: must also be suppressed from pane history.
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 1 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Your dentist appointment is at ten.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // Subsequent direct voice answer still mirrors once.
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseStarted));
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Happy to help.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    let mut mirrored_voice = Vec::new();
    while let Ok(event) = mirror.try_recv() {
        if let VoiceConversationFeedEvent::Caption {
            speaker: VoiceCaptionSpeaker::Voice,
            text,
            ..
        } = event
        {
            mirrored_voice.push(text);
        }
    }
    let mut feed_voice = Vec::new();
    while let Ok(event) = feed.try_recv() {
        if let VoiceConversationFeedEvent::Caption {
            speaker: VoiceCaptionSpeaker::Voice,
            text,
            ..
        } = event
        {
            feed_voice.push(text);
        }
    }

    assert_eq!(
        feed_voice,
        vec![
            "Noon is twelve.".to_owned(),
            "The next train leaves at four fifteen.".to_owned(),
            "Your dentist appointment is at ten.".to_owned(),
            "Happy to help.".to_owned(),
        ],
        "live feed must still carry every spoken caption"
    );
    assert_eq!(
        mirrored_voice,
        vec!["Noon is twelve.".to_owned(), "Happy to help.".to_owned()],
        "overlapping and late numbered readbacks must stay suppressed while direct replies mirror once"
    );
}

#[test]
fn row_2521_unexpected_or_replayed_readback_id_mirrors_instead_of_suppressing() {
    let shared = Shared::new(
        "conv-row-2521-unknown",
        VoiceConversationTarget {
            session_id: "sess-1".to_owned(),
            agent_id: "agent-1".to_owned(),
        },
        "Home".to_owned(),
        VoiceConversationEngine::Live {
            provider_id: "openai".to_owned(),
            stand_in: true,
        },
    );
    let mut mirror = shared.history_mirror.subscribe();
    let mut replies = super::TalkReplies::default();

    // Only readback #10 is expected.
    replies.apply(
        &shared,
        DuplexAction::AgentToolCompleted {
            call_id: "call_10".to_owned(),
            prompt: "Check logs".to_owned(),
            reply: "No errors in logs.".to_owned(),
            stored_in_pane: true,
            readback_id: Some(10),
        },
    );

    // An unexpected readback_id (#99) must NOT suppress mirroring.
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 99 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Unexpected id still mirrors.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // Expected readback #10 suppresses ONCE.
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 10 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "No errors in logs.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    // Replaying already-consumed #10 must NOT suppress a later reply.
    replies.apply(
        &shared,
        DuplexAction::Mark(DuplexMark::ReadbackResponseStarted { readback_id: 10 }),
    );
    replies.apply(
        &shared,
        DuplexAction::Transcript {
            role: "assistant".to_owned(),
            text: "Replayed id mirrors too.".to_owned(),
        },
    );
    replies.apply(&shared, DuplexAction::Mark(DuplexMark::ResponseFinished));

    let mut mirrored_voice = Vec::new();
    while let Ok(event) = mirror.try_recv() {
        if let VoiceConversationFeedEvent::Caption {
            speaker: VoiceCaptionSpeaker::Voice,
            text,
            ..
        } = event
        {
            mirrored_voice.push(text);
        }
    }
    assert_eq!(
        mirrored_voice,
        vec![
            "Unexpected id still mirrors.".to_owned(),
            "Replayed id mirrors too.".to_owned(),
        ],
        "AgentReadbackState.pending_readbacks must suppress only expected, unconsumed readback IDs"
    );
}
