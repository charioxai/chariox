//! Row 1029 B5 on the call service: an agent answers or places a call, talks through row 1037's voice loop on the
//! call's streams (scripted caller frames, recorded agent voice), and the person steers it or takes the call.
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::agent_call::{
    AgentConversation, ConversationEnd, Heard, DISCLOSURE_INCOMING, DISCLOSURE_OUTGOING,
};
use super::voice_fixture::{write_wav, ScriptedVoiceKit};
use super::*;
use crate::dictation::streaming::{DEFAULT_MIN_SPEECH_FRAMES, VAD_FRAME_BYTES};
use crate::local::{
    CallActor, CallEndReason, CallHandler, CallState, CallTranscriptSpeaker, CallVoiceMode,
};
use crate::test_temp_dir::TestTempDir;

struct Phone {
    dir: TestTempDir,
    service: Arc<CallService>,
    modem: Arc<MockModemBackend>,
    bridge: Arc<LoopbackCallBridge>,
    voice: Arc<ScriptedVoiceKit>,
}

impl Phone {
    async fn new(name: &str) -> Self {
        let dir = TestTempDir::new(name);
        let service = CallService::with_test_modem(dir.path().join("calls"));
        let (modem, bridge) = service.test_parts();
        let voice = service.test_voice();
        service.watch_modem().await;
        Self {
            dir,
            service,
            modem,
            bridge,
            voice,
        }
    }

    async fn ring(&self, number: &str) -> (crate::local::CallSnapshot, String) {
        let incoming = self.modem.simulate_incoming_call("0", number).unwrap();
        let ringing = self.service.reconcile(12 * 60).await.unwrap().remove(0);
        (ringing, incoming.id)
    }

    async fn agent_answers(
        &self,
        number: &str,
        instruction: &str,
        opening: Option<&str>,
    ) -> (String, String, Arc<AgentConversation>) {
        let (ringing, modem_call) = self.ring(number).await;
        let (answered, conversation) = self
            .service
            .answer_by_agent(&ringing.call_id, binding(instruction, opening), person())
            .await
            .unwrap();
        assert_eq!(answered.state, CallState::Active);
        (ringing.call_id, modem_call, conversation)
    }

    /// Waits until the agent's voice has said `text` (its TTS got it).
    async fn until_spoken(&self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.voice.spoken().iter().any(|said| said.contains(text)) {
            assert!(
                Instant::now() < deadline,
                "never said {text:?}: {:?}",
                self.voice.spoken()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn until_quiet(&self, conversation: &AgentConversation) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while conversation.is_agent_speaking() {
            assert!(
                Instant::now() < deadline,
                "the agent never finished speaking"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn binding(instruction: &str, opening: Option<&str>) -> AgentBinding {
    AgentBinding {
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: instruction.into(),
        opening: opening.map(str::to_string),
    }
}

fn person() -> CallActor {
    CallActor::Person {
        client: "phone".into(),
    }
}

#[tokio::test]
async fn cell_3_the_agent_answers_says_the_disclosure_first_hears_the_caller_and_hangs_up_with_a_summary(
) {
    let phone = Phone::new("calls-agent-message").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers(
            "+491701234567",
            "Take a message for the person.",
            Some("They can't take the call. Can I take a message?"),
        )
        .await;
    let open = phone.service.open_call(&call_id).unwrap();
    assert!(
        matches!(open.handler, CallHandler::Agent { ref agent_id, .. } if agent_id == "agent-1")
    );
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade);
    assert!(open.audit.disclosure_played);
    assert_eq!(
        phone.bridge.audio_use(&modem_call),
        Some(CallAudioUse::KernelVoice),
        "microphone cut"
    );

    phone.until_spoken("Can I take a message?").await;
    assert_eq!(
        phone.voice.spoken()[0],
        DISCLOSURE_INCOMING,
        "the disclosure is the first thing said"
    );
    phone.until_quiet(&conversation).await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("", true).await })
    };
    let said_at = Instant::now();
    phone
        .voice
        .caller_says("This is Anna. Please call me back about Friday.");
    let (heard, _) = waiting.await.unwrap();
    assert_eq!(
        heard,
        Heard::Reply("This is Anna. Please call me back about Friday.".into())
    );
    assert!(
        said_at.elapsed() < Duration::from_secs(2),
        "the line arrives within 2 s"
    );
    let lines = phone.service.lines(&call_id, 0);
    assert!(lines
        .iter()
        .any(|line| line.speaker == CallTranscriptSpeaker::Agent
            && line.text.starts_with(DISCLOSURE_INCOMING)));
    assert!(lines
        .iter()
        .any(|line| line.speaker == CallTranscriptSpeaker::Caller
            && line.text == "This is Anna. Please call me back about Friday."));

    let AgentHangUp::Ended(ended) = phone
        .service
        .agent_hang_up(
            &call_id,
            Some("Thank you, I will pass it on. Goodbye."),
            "Anna asks for a call back about Friday.",
        )
        .await
        .unwrap()
    else {
        panic!("the agent ended the call");
    };

    assert!(
        phone
            .voice
            .spoken()
            .iter()
            .any(|said| said.contains("Goodbye.")),
        "the farewell is said first"
    );
    assert_eq!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    );
    assert_eq!(
        ended.audit.ended_by,
        Some(CallActor::Agent {
            agent_id: "agent-1".into()
        })
    );
    assert_eq!(
        ended.audit.summary.as_deref(),
        Some("Anna asks for a call back about Friday.")
    );
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(!phone.bridge.is_bridged(&modem_call));
    let heard_by_caller = phone.dir.path().join("caller-heard.wav");
    write_wav(&heard_by_caller, &phone.voice.sink.pcm_bytes());
    assert!(std::fs::metadata(&heard_by_caller).unwrap().len() > 44 + 6_400 * 2);
    assert!(
        phone.service.conversation(&call_id).is_none(),
        "the call is done"
    );
}

#[tokio::test]
async fn cell_4_the_person_steers_a_screening_agent() {
    let phone = Phone::new("calls-agent-screen").await;
    let (call_id, _, conversation) = phone
        .agent_answers(
            "+491709999999",
            "Screen the call.",
            Some("Who is calling, and what is it about?"),
        )
        .await;
    phone.until_spoken("Who is calling").await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("", true).await })
    };

    phone
        .service
        .instruct(&call_id, "Say I'll call back at 5.")
        .unwrap();

    let (heard, _) = waiting.await.unwrap();
    assert_eq!(heard, Heard::Instruction("Say I'll call back at 5.".into()));
    assert!(phone
        .service
        .lines(&call_id, 0)
        .iter()
        .any(|line| line.speaker == CallTranscriptSpeaker::PersonInstruction));
    let (_, _) = conversation
        .speak("They will call you back at 5.", false)
        .await;
    phone.until_spoken("call you back at 5").await;
}

#[tokio::test]
async fn cell_7_the_caller_talks_over_the_agent_and_its_voice_stops_within_200_ms() {
    let phone = Phone::new("calls-agent-barge").await;
    let (_, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.until_quiet(&conversation).await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move {
            conversation
                .speak(
                    "First sentence. Second sentence. Third sentence. Fourth sentence.",
                    true,
                )
                .await
        })
    };
    phone.until_spoken("First sentence.").await;
    let before = phone.voice.sink.total_bytes_written();

    phone
        .voice
        .caller_says("Sorry, can I just leave my number?");

    let (heard, _) = waiting.await.unwrap();
    assert_eq!(
        heard,
        Heard::Interrupted("Sorry, can I just leave my number?".into())
    );
    assert!(phone.voice.sink.stop_count() >= 1, "playback stopped");
    let after_onset = phone.voice.sink.total_bytes_written() - before;
    let budget = (DEFAULT_MIN_SPEECH_FRAMES + 1) * VAD_FRAME_BYTES;
    assert!(
        after_onset <= budget,
        "{after_onset} bytes after the caller spoke"
    );
    assert!(
        budget <= 200 * 32,
        "the onset budget is at most 200 ms of audio"
    );
    assert!(
        !phone
            .voice
            .spoken()
            .iter()
            .any(|said| said.contains("Fourth")),
        "the rest was not said"
    );
}

#[tokio::test]
async fn cell_8_take_over_stops_the_agent_mid_word_and_gives_the_person_the_microphone() {
    let phone = Phone::new("calls-agent-take-over").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.until_quiet(&conversation).await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move {
            conversation
                .speak("One. Two. Three. Four. Five. Six. Seven. Eight.", true)
                .await
        })
    };
    phone.until_spoken("One.").await;

    let tapped = Instant::now();
    let taken = phone.service.take_over(&call_id, person()).await.unwrap();
    let stopped_after = tapped.elapsed();
    let written = phone.voice.sink.total_bytes_written();
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert!(
        stopped_after < Duration::from_millis(300),
        "{stopped_after:?}"
    );
    assert_eq!(
        phone.voice.sink.total_bytes_written(),
        written,
        "no agent audio after the tap"
    );
    assert_eq!(
        waiting.await.unwrap().0,
        Heard::Ended(ConversationEnd::PersonTookOver)
    );
    assert_eq!(taken.handler, CallHandler::Person);
    assert_eq!(taken.state, CallState::Active);
    assert_eq!(
        phone.bridge.audio_use(&modem_call),
        Some(CallAudioUse::Person),
        "microphone back"
    );
    assert!(phone
        .service
        .lines(&call_id, 0)
        .iter()
        .any(|line| line.text == "The person took over the call."));
    let error = phone.service.instruct(&call_id, "say hi").unwrap_err();
    assert!(error.to_string().contains("No agent"), "{error}");
    let refused = phone
        .service
        .agent_hang_up(&call_id, None, "summary")
        .await
        .err()
        .expect("the person's call");
    assert!(
        refused.to_string().contains("person took this call"),
        "{refused}"
    );
}

#[tokio::test]
async fn cell_10_an_agents_outgoing_call_says_the_disclosure_when_answered() {
    let phone = Phone::new("calls-agent-outgoing").await;
    let PlaceOutcome::Placed(placed) = phone
        .service
        .place_for_agent(
            "0170 1234567",
            binding("Ask for the opening hours.", None),
            person(),
        )
        .await
        .unwrap()
    else {
        panic!("dialled");
    };
    assert!(matches!(placed.handler, CallHandler::Agent { .. }));
    assert_eq!(
        phone.voice.opened(),
        0,
        "no voice before the other side answers"
    );
    let dialled = phone.modem.list_calls("0").await.unwrap().remove(0);

    phone.modem.remote_answer("0", &dialled.id).unwrap();
    let changed = phone.service.reconcile(600).await.unwrap();

    assert_eq!(changed[0].state, CallState::Active);
    assert!(changed[0].audit.disclosure_played);
    phone.until_spoken(DISCLOSURE_OUTGOING).await;
    assert_eq!(phone.voice.spoken()[0], DISCLOSURE_OUTGOING);
    let conversation = phone.service.conversation(&placed.call_id).unwrap();
    phone.until_quiet(&conversation).await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move {
            conversation
                .speak("What are your opening hours?", true)
                .await
        })
    };
    phone.until_spoken("opening hours").await;
    phone.until_quiet(&conversation).await;
    phone.voice.caller_says("We are open nine to five.");
    assert_eq!(
        waiting.await.unwrap().0,
        Heard::Reply("We are open nine to five.".into())
    );
}

#[tokio::test]
async fn cell_12_a_dropped_call_ends_the_agent_and_the_summary_still_lands() {
    let phone = Phone::new("calls-agent-dropped").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("", true).await })
    };

    phone.modem.remote_hangup("0", &modem_call).unwrap();
    let ended = phone.service.reconcile(600).await.unwrap();

    assert_eq!(
        ended[0].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert_eq!(
        waiting.await.unwrap().0,
        Heard::Ended(ConversationEnd::CallEnded)
    );
    assert!(!phone.bridge.is_bridged(&modem_call));
    assert!(matches!(
        phone
            .service
            .agent_hang_up(&call_id, Some("bye"), "The caller hung up.")
            .await
            .unwrap(),
        AgentHangUp::AlreadyEnded
    ));
}

#[tokio::test]
async fn one_agent_call_at_a_time_and_no_voice_means_no_answer() {
    let phone = Phone::new("calls-agent-one").await;
    phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    let (second, _) = phone.ring("+491707654321").await;
    let error = phone
        .service
        .answer_by_agent(&second.call_id, binding("Take a message.", None), person())
        .await
        .err()
        .expect("busy");
    assert!(
        error.to_string().contains("one agent call at a time"),
        "{error}"
    );

    let dir = TestTempDir::new("calls-agent-no-voice");
    let modem = Arc::new(MockModemBackend::new());
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        modem.clone(),
        Arc::new(LoopbackCallBridge::new()),
    );
    service.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    let error = service
        .answer_by_agent(&ringing.call_id, binding("Take a message.", None), person())
        .await
        .err()
        .expect("no call voice");
    assert!(error.to_string().contains("no call voice"), "{error}");
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Terminated,
        "the caller does not wait in silence"
    );
}
