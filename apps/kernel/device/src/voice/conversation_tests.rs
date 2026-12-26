use super::Captions;
use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent};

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

#[test]
fn row_2505_instructions_allow_direct_answers_and_forbid_fabrication() {
    let prompt = super::conversation_instructions("Studio");
    assert!(prompt.contains("Answer directly at once"));
    assert!(prompt.contains("do not call ask_chariox_agent"));
    assert!(prompt.contains(super::HANDOVER_NOTICE));
    assert!(prompt.contains("Never guess, invent, or state anything that is not true"));
    assert!(!prompt.contains("whenever the person asks for anything"));
}

#[tokio::test]
async fn row_2505_silent_handover_emits_truthful_notice_and_sound_of_life_until_agent_replies() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::oneshot;

    use crate::error::DaemonError;
    use crate::local::{VoiceConversationEngine, VoiceConversationState, VoiceConversationTarget};
    use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture};

    struct GatedAgent(std::sync::Mutex<Option<oneshot::Receiver<String>>>);
    impl AgentToolInvoker for GatedAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let rx = self.0.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(rx.await.unwrap()) })
        }
    }

    let shared = super::Shared::new(
        "voice-row2505-silent",
        VoiceConversationTarget {
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
        },
        "Studio".into(),
        VoiceConversationEngine::Live {
            provider_id: "openai".into(),
            stand_in: true,
        },
    );
    let mut feed = shared.feed.subscribe();
    let (done_tx, done_rx) = oneshot::channel();
    let invoker = super::ThinkingInvoker {
        inner: Arc::new(GatedAgent(std::sync::Mutex::new(Some(done_rx)))),
        shared: Arc::clone(&shared),
        local_voice: None,
    };

    let task = tokio::spawn(async move {
        invoker
            .invoke_agent("room-1", "agent-1", "Check my schedule.")
            .await
            .unwrap()
    });

    // Collect feed events while the slow agent is thinking (~950 ms -> immediate notice + >=2 pulses).
    let mut captions = Vec::new();
    let mut audio_count = 0usize;
    let mut states = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(950);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::State { state })) => states.push(state),
            Ok(Ok(VoiceConversationFeedEvent::Caption { speaker, text, .. })) => {
                captions.push((speaker, text))
            }
            Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) => audio_count += 1,
            Ok(Ok(_)) => {}
            _ => break,
        }
    }

    assert!(
        states.contains(&VoiceConversationState::Thinking),
        "entered Thinking state: {states:?}"
    );
    assert!(
        captions
            .iter()
            .any(|(speaker, text)| *speaker == VoiceCaptionSpeaker::Voice
                && text == super::HANDOVER_NOTICE),
        "silent handover emitted truthful notice caption: {captions:?}"
    );
    assert!(
        audio_count >= 2,
        "expected immediate cue plus sound-of-life pulses while waiting, got {audio_count}"
    );

    done_tx.send("All clear.".into()).unwrap();
    assert_eq!(task.await.unwrap(), "All clear.");

    // After the agent completes, no stray waiting pulses arrive.
    let quiet_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut stray_audio = 0usize;
    while tokio::time::Instant::now() < quiet_deadline {
        if let Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) =
            tokio::time::timeout_at(quiet_deadline, feed.recv()).await
        {
            stray_audio += 1;
        }
    }
    assert_eq!(
        stray_audio, 0,
        "sound of life stops immediately when agent replies"
    );
}

#[tokio::test]
async fn row_2505_spoken_handover_skips_duplicate_notice_and_barge_in_silences_pulses() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::oneshot;

    use crate::error::DaemonError;
    use crate::local::{VoiceConversationEngine, VoiceConversationTarget};
    use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture};

    struct GatedAgent(std::sync::Mutex<Option<oneshot::Receiver<String>>>);
    impl AgentToolInvoker for GatedAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let rx = self.0.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(rx.await.unwrap()) })
        }
    }

    let shared = super::Shared::new(
        "voice-row2505-spoken",
        VoiceConversationTarget {
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
        },
        "Studio".into(),
        VoiceConversationEngine::Live {
            provider_id: "openai".into(),
            stand_in: true,
        },
    );
    // Live voice already spoke before calling ask_chariox_agent.
    shared.note_voice_spoke();
    let mut feed = shared.feed.subscribe();
    let (done_tx, done_rx) = oneshot::channel();
    let invoker = super::ThinkingInvoker {
        inner: Arc::new(GatedAgent(std::sync::Mutex::new(Some(done_rx)))),
        shared: Arc::clone(&shared),
        local_voice: None,
    };
    let task = tokio::spawn(async move {
        invoker
            .invoke_agent("room-1", "agent-1", "Check my repo.")
            .await
            .unwrap()
    });

    // Wait for first sound-of-life pulse (~500 ms), ensure NO duplicate handover notice caption.
    let mut duplicate_notices = 0usize;
    let mut pulses_before_barge = 0usize;
    let first_phase = tokio::time::Instant::now() + Duration::from_millis(520);
    while tokio::time::Instant::now() < first_phase {
        match tokio::time::timeout_at(first_phase, feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::Caption { text, .. }))
                if text == super::HANDOVER_NOTICE =>
            {
                duplicate_notices += 1;
            }
            Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) => pulses_before_barge += 1,
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert_eq!(
        duplicate_notices, 0,
        "must not duplicate notice when voice already spoke"
    );
    assert!(
        pulses_before_barge >= 1,
        "still emits sound of life while waiting"
    );

    // Barge-in silences waiting pulses while caller is speaking.
    shared.note_barge_in();
    let mut audio_during_barge = 0usize;
    let barge_phase = tokio::time::Instant::now() + Duration::from_millis(550);
    while tokio::time::Instant::now() < barge_phase {
        if let Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) =
            tokio::time::timeout_at(barge_phase, feed.recv()).await
        {
            audio_during_barge += 1;
        }
    }
    assert_eq!(
        audio_during_barge, 0,
        "zero sound-of-life pulses while caller is speaking"
    );

    done_tx.send("Done.".into()).unwrap();
    assert_eq!(task.await.unwrap(), "Done.");
}

#[tokio::test]
async fn row_2505_previous_direct_reply_does_not_suppress_notice_on_next_silent_handover() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{broadcast, oneshot};

    use crate::error::DaemonError;
    use crate::local::{VoiceConversationEngine, VoiceConversationTarget};
    use crate::voice_capabilities::duplex::{
        AgentToolInvoker, BoxFuture, DuplexAction, DuplexMark,
    };

    struct GatedAgent(std::sync::Mutex<Option<oneshot::Receiver<String>>>);
    impl AgentToolInvoker for GatedAgent {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            let rx = self.0.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(rx.await.unwrap()) })
        }
    }

    let shared = super::Shared::new(
        "voice-row2505-turn-reset",
        VoiceConversationTarget {
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
        },
        "Studio".into(),
        VoiceConversationEngine::Live {
            provider_id: "openai".into(),
            stand_in: true,
        },
    );
    let (actions_tx, actions_rx) = broadcast::channel(32);
    let pump = tokio::spawn(super::pump_actions(
        std::sync::Weak::new(),
        "voice-row2505-turn-reset".into(),
        actions_rx,
        Arc::clone(&shared),
    ));

    // Turn 1: live voice answers a simple question directly and finishes (no tool call).
    actions_tx
        .send(DuplexAction::Mark(DuplexMark::ResponseStarted))
        .unwrap();
    actions_tx
        .send(DuplexAction::PlayAudio {
            pcm: vec![1, 2, 3, 4],
            sample_rate_hz: 24_000,
        })
        .unwrap();
    actions_tx
        .send(DuplexAction::Transcript {
            role: "assistant".into(),
            text: "68.".into(),
        })
        .unwrap();
    actions_tx
        .send(DuplexAction::Mark(DuplexMark::ResponseFinished))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Turn 2: silent handover without a prior CallerSpeechStarted (e.g., Gemini Live).
    let mut feed = shared.feed.subscribe();
    let (done_tx, done_rx) = oneshot::channel();
    let invoker = super::ThinkingInvoker {
        inner: Arc::new(GatedAgent(std::sync::Mutex::new(Some(done_rx)))),
        shared: Arc::clone(&shared),
        local_voice: None,
    };
    let task = tokio::spawn(async move {
        invoker
            .invoke_agent("room-1", "agent-1", "Check my repo.")
            .await
            .unwrap()
    });

    let mut notice_lines = Vec::new();
    let mut saw_immediate_audio = false;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, feed.recv()).await {
            Ok(Ok(VoiceConversationFeedEvent::Caption { line, text, .. })) => {
                notice_lines.push((line, text));
            }
            Ok(Ok(VoiceConversationFeedEvent::Audio { .. })) => {
                saw_immediate_audio = true;
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert!(
        notice_lines
            .iter()
            .any(|(line, text)| *line >= 1 && text == super::HANDOVER_NOTICE),
        "handover notice must start on its own caption line without merging into previous reply: {notice_lines:?}"
    );
    assert!(
        saw_immediate_audio,
        "previous direct reply must not delay immediate handover audio"
    );

    done_tx.send("Clean.".into()).unwrap();
    assert_eq!(task.await.unwrap(), "Clean.");
    drop(actions_tx);
    let _ = pump.await;
}
