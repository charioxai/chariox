// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use super::{pump_actions, read_aloud, Captions, Shared};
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
use crate::voice_capabilities::duplex::DuplexAction;
use crate::voice_capabilities::DuplexMark;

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

#[tokio::test]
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
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-response-finished".to_owned(),
        actions_rx,
        shared.clone(),
    ));

    let _ = actions_tx.send(DuplexAction::PlayAudio {
        pcm: vec![0u8; 320],
        sample_rate_hz: 24_000,
    });
    let _ = actions_tx.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "First reply.".to_owned(),
    });
    let _ = actions_tx.send(DuplexAction::Mark(DuplexMark::ResponseFinished));
    let _ = actions_tx.send(DuplexAction::Transcript {
        role: "assistant".to_owned(),
        text: "Second reply.".to_owned(),
    });
    drop(actions_tx);
    pump.await.expect("pump finishes when channel closes");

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

mod phone_v013_tests {
    use base64::Engine as _;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio_tungstenite::tungstenite::Message;

    use super::*;
    use crate::config::UserCredentialVaultConfig;
    use crate::device::{DeviceEnvironment, DeviceServices};
    use crate::voice::conversation::{
        conversation_instructions, NewConversation, VoiceConversations,
    };
    use crate::voice_capabilities::duplex::{
        AgentToolInvoker, BoxFuture, OpenAiRealtimeCodec, TurnEnd,
    };
    use crate::voice_capabilities::gemini_live::{
        GeminiLiveCodec, GEMINI_LIVE_DEFAULT_MODEL, GEMINI_LIVE_DEFAULT_VOICE,
    };
    use crate::voice_capabilities::{DuplexSessionManager, VaultKeyResolver};

    struct TestKeys;
    impl VaultKeyResolver for TestKeys {
        fn resolve_key(
            &self,
            _owner_id: &str,
            _provider_id: &str,
            _vault: Option<&UserCredentialVaultConfig>,
        ) -> Result<zeroize::Zeroizing<String>, DaemonError> {
            Ok(zeroize::Zeroizing::new("sk-test-v013".to_owned()))
        }
    }

    struct NoopAgent;
    impl AgentToolInvoker for NoopAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            Box::pin(async { Ok("Done.".to_owned()) })
        }
    }

    struct StandInRealtime {
        url: String,
        received: Arc<Mutex<Vec<Value>>>,
        send: tokio::sync::mpsc::UnboundedSender<Value>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for StandInRealtime {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl StandInRealtime {
        async fn start() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
            let received_clone = Arc::clone(&received);
            let (send, mut recv) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let task = tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut source) = ws.split();
                loop {
                    tokio::select! {
                        Some(msg) = source.next() => match msg {
                            Ok(Message::Text(text)) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    received_clone.lock().unwrap().push(v);
                                }
                            }
                            Ok(Message::Close(_)) | Err(_) => break,
                            _ => {}
                        },
                        Some(out) = recv.recv() => {
                            if sink.send(Message::Text(out.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        else => break,
                    }
                }
            });
            Self {
                url: format!("ws://{addr}"),
                received,
                send,
                task,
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
                .filter(|v| v.get("type").and_then(Value::as_str) == Some(kind))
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
    async fn phone_v013_talk_waits_for_page_audio_playout_before_listening() {
        let dir = TestTempDir::new("conv-v013-main-playout-listening");
        let standin = StandInRealtime::start().await;
        let sessions = DuplexSessionManager::with_test_config(
            Arc::new(TestKeys),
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
                invoker: Arc::new(NoopAgent),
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

        let pcm_600ms = base64::engine::general_purpose::STANDARD.encode(vec![0x12u8; 28_800]);
        let started = tokio::time::Instant::now();
        let _ = standin.send.send(json!({ "type": "response.created" }));
        let _ = standin
            .send
            .send(json!({ "type": "response.output_audio.delta", "delta": pcm_600ms }));
        let _ = standin.send.send(json!({ "type": "response.done" }));

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            conversations.list("owner-1")[0].state,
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
        let dir = TestTempDir::new("conv-v013-main-playout-mute");
        let standin = StandInRealtime::start().await;
        let sessions = DuplexSessionManager::with_test_config(
            Arc::new(TestKeys),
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
                invoker: Arc::new(NoopAgent),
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

        let dir_oai = TestTempDir::new("conv-v013-main-tool-desc-oai");
        let standin_oai = StandInRealtime::start().await;
        let sessions_oai = DuplexSessionManager::with_test_config(
            Arc::new(TestKeys),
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
                invoker: Arc::new(NoopAgent),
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

        let dir_gem = TestTempDir::new("conv-v013-main-tool-desc-gemini");
        let standin_gem = StandInRealtime::start().await;
        let sessions_gem = DuplexSessionManager::with_test_config(
            Arc::new(TestKeys),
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
                invoker: Arc::new(NoopAgent),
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
