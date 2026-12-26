// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use super::{pump_actions, pump_session_actions, read_aloud, Captions, Shared};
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
use crate::voice_capabilities::duplex::{DuplexAction, ReplyUsage};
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
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-mid-reply-closed".to_owned(),
        actions_rx,
        shared.clone(),
    ));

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

#[tokio::test]
async fn mid_reply_channel_drop_stops_playback_and_leaves_speaking() {
    let shared = live_shared("conv-mid-reply-recv-closed");
    let mut feed = shared.feed.subscribe();
    let (actions_tx, actions_rx) = broadcast::channel(16);
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-mid-reply-recv-closed".to_owned(),
        actions_rx,
        shared.clone(),
    ));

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
    let mut captions = Captions::default();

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
    let reason1 = pump_session_actions(&mut captions, &mut rx1, &shared).await;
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
    let _ = pump_session_actions(&mut captions, &mut rx2, &shared).await;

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
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-reply-dropped".to_owned(),
        actions_rx,
        shared.clone(),
    ));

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
    let pump = tokio::spawn(pump_actions(
        Weak::new(),
        "conv-thinking-drop".to_owned(),
        actions_rx,
        shared.clone(),
    ));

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
