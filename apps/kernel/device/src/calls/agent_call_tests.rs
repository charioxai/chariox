// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1029 B5 on the call service: an agent answers or places a call, talks through row 1037's voice loop on the
//! call's streams (scripted caller frames, recorded agent voice), and the person steers it or takes the call.
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::agent_call::{
    AgentConversation, ConversationEnd, Farewell, Heard, DISCLOSURE_INCOMING, DISCLOSURE_OUTGOING,
};
use super::voice_fixture::{write_wav, ScriptedVoiceKit, SENTENCE_BYTES};
use super::*;
use crate::dictation::streaming::{DEFAULT_MIN_SPEECH_FRAMES, VAD_FRAME_BYTES};
use crate::local::{
    CallActor, CallAudioOwner, CallEndReason, CallHandler, CallState, CallTranscriptSpeaker,
    CallVoiceMode, CallVoiceStage,
};
use crate::test_temp_dir::TestTempDir;

pub struct Phone {
    dir: TestTempDir,
    pub service: Arc<CallService>,
    modem: Arc<MockModemBackend>,
    bridge: Arc<LoopbackCallBridge>,
    pub voice: Arc<ScriptedVoiceKit>,
}

impl Phone {
    pub async fn new(name: &str) -> Self {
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

    pub async fn ring(&self, number: &str) -> (crate::local::CallSnapshot, String) {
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
    pub async fn until_spoken(&self, text: &str) {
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

    /// Waits until the call has carried the agent's first sound. Its voice getting a sentence
    /// comes earlier, and a caller cannot interrupt a greeting that has not started.
    async fn until_audible(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.voice.sink.total_bytes_written() == 0 {
            assert!(Instant::now() < deadline, "the agent was never heard");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn until_interrupted(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.voice.sink.stop_count() == 0 {
            assert!(Instant::now() < deadline, "playback never stopped");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn caller_starts(&self, conversation: &AgentConversation) {
        self.until_spoken(DISCLOSURE_INCOMING).await;
        self.until_quiet(conversation).await;
        self.voice.caller_says("Hello.");
        assert_eq!(
            conversation.speak("", true).await.0,
            Heard::Reply("Hello.".into())
        );
    }

    pub async fn until_quiet(&self, conversation: &AgentConversation) {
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

pub fn binding(instruction: &str, opening: Option<&str>) -> AgentBinding {
    AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: instruction.into(),
        opening: opening.map(str::to_string),
        context: Default::default(),
        system_prompt_additions: None,
    }
}

pub fn person() -> CallActor {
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
async fn row_1409_a_call_loads_the_voice_for_its_greeting_before_the_recogniser() {
    let phone = Phone::new("call-loads").await;
    let (_, _, conversation) = phone
        .agent_answers("+34600000001", "Take the call.", None)
        .await;
    phone.caller_starts(&conversation).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.tts.loads.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "it never loaded both");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        *phone.voice.tts.loads.lock().unwrap(),
        ["voice", "recogniser"]
    );
}

#[tokio::test]
async fn incoming_greeting_waits_for_words_after_an_empty_transcription() {
    let phone = Phone::new("calls-greeting-empty").await;
    let (_, _, conversation) = phone
        .agent_answers("+491701234567", "Screen the call.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;
    // The first tool arrives after the automatic greeting. Its question must not be queued.
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("Who is calling?", true).await })
    };
    phone.voice.caller_says("");
    phone.voice.caller_says("[BLANK_AUDIO] (noise) ...");
    phone.voice.caller_says("Anna here.");
    let (heard, spoken) = waiting.await.unwrap();
    assert_eq!(heard, Heard::Reply("Anna here.".into()));
    assert_eq!(spoken, 0);
    assert_eq!(phone.voice.spoken(), [DISCLOSURE_INCOMING]);
    assert_eq!(conversation.lines_after(0).len(), 2);
    assert_eq!(
        conversation.speak("How can I help?", false).await.0,
        Heard::Queued
    );
    phone.until_spoken("How can I help?").await;
}

#[tokio::test]
async fn incoming_greeting_interrupted_by_noise_does_not_mark_later_words_as_an_interruption() {
    let phone = Phone::new("calls-greeting-noise").await;
    // The greeting cannot end before the noise reaches it.
    let greeting = phone.voice.tts.hold("May I take a message?");
    let (_, _, conversation) = phone
        .agent_answers(
            "+491701234567",
            "Screen the call.",
            Some("May I take a message?"),
        )
        .await;
    phone.until_audible().await;
    phone.voice.caller_says("");
    phone.until_interrupted().await;
    drop(greeting);
    phone.until_quiet(&conversation).await;
    phone.voice.caller_says("Good morning.");
    let (heard, _) = conversation.speak("", true).await;
    assert_eq!(heard, Heard::Reply("Good morning.".into()));
    assert_eq!(conversation.lines_after(0).len(), 2);
}

#[tokio::test]
async fn incoming_greeting_starts_the_quiet_wait_at_the_end_of_playback() {
    let phone = Phone::new("calls-greeting-time").await;
    let (_, _, conversation) = phone
        .agent_answers(
            "+491701234567",
            "Screen the call.",
            Some("May I take a message?"),
        )
        .await;
    phone.until_spoken("May I take a message?").await;
    let last_sentence = tokio::time::Instant::now();
    phone.until_quiet(&conversation).await;
    let playback_done = tokio::time::Instant::now();
    // Only the tool's clock moves. The voice loop remains on its own thread.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    assert_eq!(
        conversation.speak("Who is calling?", false).await,
        (Heard::Waiting, 0)
    );
    assert_eq!(
        conversation.speak("Hello?", true).await,
        (Heard::Silence, 0)
    );
    let silence = tokio::time::Instant::now();
    assert!(silence >= last_sentence + Duration::from_secs(20));
    assert!(silence <= playback_done + Duration::from_secs(20) + Duration::from_millis(10));
    tokio::time::resume();
    assert_eq!(
        phone.voice.spoken(),
        [DISCLOSURE_INCOMING, "May I take a message?"]
    );
    assert_eq!(
        conversation.speak("Are you still there?", false).await.0,
        Heard::Queued
    );
    phone.until_spoken("Are you still there?").await;
}

#[tokio::test]
async fn cell_7_the_caller_talks_over_the_agent_and_its_voice_stops_within_200_ms() {
    let phone = Phone::new("calls-agent-barge").await;
    let (_, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    let pre_reply_bytes = phone.voice.sink.total_bytes_written();
    // Long enough that a stalled test still interrupts it: 0.4 s a sentence.
    let reply = format!(
        "First sentence. {}Last sentence.",
        "Another sentence. ".repeat(40)
    );
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak(&reply, true).await })
    };
    phone.until_spoken("First sentence.").await;
    let deadline = Instant::now() + Duration::from_secs(2);
    while phone.voice.sink.total_bytes_written() == pre_reply_bytes && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The caller's speech is the clock (20 ms a frame): after this much of it the voice must have
    // stopped. How long the loop waits for the processor says nothing about that.
    let budget = DEFAULT_MIN_SPEECH_FRAMES + 1;
    phone
        .voice
        .caller_interrupts("Sorry, can I just leave my number?", budget);

    let (heard, _) = waiting.await.unwrap();
    assert_eq!(
        heard,
        Heard::Interrupted("Sorry, can I just leave my number?".into())
    );
    let held = phone.voice.held().expect("the caller waited for the voice");
    assert!(
        held.stopped,
        "the voice did not stop after {budget} frames of the caller's speech"
    );
    assert_eq!(
        phone.voice.sink.total_bytes_written(),
        held.bytes_written,
        "nothing more is played once the voice stopped"
    );
    assert!(
        budget * VAD_FRAME_BYTES <= 200 * 32,
        "the onset budget is at most 200 ms of audio"
    );
    assert!(
        !phone
            .voice
            .spoken()
            .iter()
            .any(|said| said.contains("Last")),
        "the rest was not said"
    );
}

#[tokio::test]
async fn cell_8_take_over_stops_the_agent_mid_word_and_gives_the_person_the_microphone() {
    let phone = Phone::new("calls-agent-take-over").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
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

/// Row 2269 on the phone's own voice: a goodbye answers the words the agent has heard; words it has not heard bring the
/// hang-up back once.
#[tokio::test]
async fn row_2269_the_phones_own_voice_hangs_up_only_after_what_the_caller_says() {
    let phone = Phone::new("calls-agent-goodbye").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    phone.voice.caller_says("And one more thing.");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !phone
        .service
        .lines(&call_id, 0)
        .iter()
        .any(|line| line.text == "And one more thing.")
    {
        assert!(Instant::now() < deadline, "never recognized");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let goodbye = Some("Thank you, goodbye.");
    let back = phone.service.agent_says_goodbye(&call_id, goodbye).await;
    assert!(
        back.as_deref()
            .is_some_and(|words| words.contains("And one more thing.")),
        "{back:?}"
    );
    assert!(!phone
        .voice
        .spoken()
        .iter()
        .any(|said| said.contains("goodbye")));
    assert_eq!(
        phone.service.agent_says_goodbye(&call_id, goodbye).await,
        None
    );
    phone.until_spoken("Thank you, goodbye.").await;

    let phone = Phone::new("calls-agent-goodbye-heard").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    assert_eq!(
        phone.service.agent_says_goodbye(&call_id, goodbye).await,
        None,
        "the goodbye is the answer to the words the agent has heard"
    );
    phone.until_spoken("Thank you, goodbye.").await;
}

/// The caller talks over the agent's sentence while the goodbye waits behind it: the goodbye does not play over them.
#[tokio::test]
async fn row_2269_the_phones_own_voice_drops_a_goodbye_the_caller_comes_before() {
    let phone = Phone::new("calls-agent-goodbye-behind").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    conversation
        .speak("They are back tomorrow. Please call again then.", false)
        .await;
    let first = {
        let (service, call_id) = (Arc::clone(&phone.service), call_id.clone());
        tokio::spawn(async move {
            service
                .agent_says_goodbye(&call_id, Some("Thank you, goodbye."))
                .await
        })
    };
    phone.until_spoken("back tomorrow").await;
    phone.voice.caller_interrupts("Wait, at what time?", 20);
    assert_eq!(first.await.unwrap().as_deref(), Some("Wait, at what time?"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("goodbye")),
        "{spoken:?}"
    );
    assert_eq!(conversation.ended(), None);
}

/// The agent's hang-up is stopped while its goodbye waits behind its sentence, and the caller says nothing: the goodbye is
/// not said, and the agent's next words are, without waiting for the caller.
#[tokio::test]
async fn row_2269_the_phones_own_voice_never_says_the_goodbye_of_a_stopped_hang_up() {
    let phone = Phone::new("calls-agent-goodbye-stopped").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    conversation
        .speak("They are back tomorrow. Please call again then.", false)
        .await;
    let first = {
        let (service, call_id) = (Arc::clone(&phone.service), call_id.clone());
        tokio::spawn(async move {
            service
                .agent_says_goodbye(&call_id, Some("Thank you, goodbye."))
                .await
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !conversation.farewell_queued() {
        assert!(Instant::now() < deadline, "the goodbye never began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    conversation
        .speak("The address is Lindenstrasse 5.", false)
        .await;
    phone.until_spoken("Lindenstrasse").await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("goodbye")),
        "{spoken:?}"
    );
    assert!(!conversation.farewell_queued());
    assert_eq!(conversation.ended(), None);
}

/// The same when the caller says something first: the agent hears it, and answers.
#[tokio::test]
async fn row_2269_after_a_stopped_hang_up_the_agent_still_hears_the_caller_first() {
    let phone = Phone::new("calls-agent-goodbye-answered").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    conversation
        .speak("They are back tomorrow. Please call again then.", false)
        .await;
    let first = {
        let (service, call_id) = (Arc::clone(&phone.service), call_id.clone());
        tokio::spawn(async move {
            service
                .agent_says_goodbye(&call_id, Some("Thank you, goodbye."))
                .await
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !conversation.farewell_queued() {
        assert!(Instant::now() < deadline, "the goodbye never began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    phone.until_spoken("call again then").await;
    phone.voice.caller_says("Where are you?");
    assert!(matches!(
        conversation.speak("", true).await.0,
        Heard::Reply(_) | Heard::Interrupted(_)
    ));
    conversation
        .speak("The address is Lindenstrasse 5.", false)
        .await;
    phone.until_spoken("Lindenstrasse").await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("goodbye")),
        "{spoken:?}"
    );
    assert!(!conversation.farewell_queued());
    assert_eq!(conversation.ended(), None);
}

/// The same while the agent is muted: none of its words began to play, so its next ones wait for no end.
#[tokio::test]
async fn row_2269_after_a_stopped_hang_up_on_a_muted_call_the_agent_can_speak_again() {
    let phone = Phone::new("calls-agent-goodbye-muted").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    conversation.set_muted(true);
    conversation.speak("They are back tomorrow.", false).await;
    let first = {
        let (service, call_id) = (Arc::clone(&phone.service), call_id.clone());
        tokio::spawn(async move {
            service
                .agent_says_goodbye(&call_id, Some("Thank you, goodbye."))
                .await
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !conversation.farewell_queued() {
        assert!(Instant::now() < deadline, "the goodbye never began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    conversation.set_muted(false);
    let (_, taken) = conversation
        .speak("The address is Lindenstrasse 5.", false)
        .await;
    assert!(taken > 0, "the words were refused");
    phone.until_spoken("Lindenstrasse").await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("goodbye")),
        "{spoken:?}"
    );
}

/// Row 2630: cancelling a hang-up that had its own goodbye before the voice has taken the
/// sentence queued ahead of it drops only the goodbye; the earlier sentence is still spoken.
#[tokio::test]
async fn row_2269_cancelled_hang_up_keeps_queued_sentence_before_voice_takes_it() {
    let phone = Phone::new("calls-agent-goodbye-cancel-keeps-queued").await;
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;
    // Hold the voice from taking the first sentence until after the hang-up is cancelled.
    conversation.set_muted(true);
    conversation
        .speak("They are back tomorrow. Please call again then.", false)
        .await;
    let first = {
        let (service, call_id) = (Arc::clone(&phone.service), call_id.clone());
        tokio::spawn(async move {
            service
                .agent_says_goodbye(&call_id, Some("Thank you, goodbye."))
                .await
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !conversation.farewell_queued() {
        assert!(Instant::now() < deadline, "the goodbye never began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    conversation.set_muted(false);
    phone.until_spoken("call again then").await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|said| said.contains("goodbye")),
        "{spoken:?}"
    );
    assert!(!conversation.farewell_queued());
    assert_eq!(conversation.ended(), None);
}

/// Row 2630: multiple sentences queued ahead of a cancelled hang-up stay in exact order while the
/// hang-up's own goodbye is removed.
#[tokio::test]
async fn row_2269_cancelled_hang_up_keeps_multiple_queued_sentences_in_order() {
    let conversation = Arc::new(AgentConversation::new(
        "call-cancel-order".into(),
        "room-1".into(),
        "agent-1".into(),
        "Take a message.".into(),
        Box::new(|| {}),
    ));
    conversation.set_live(true);
    conversation.speak("First sentence.", false).await;
    conversation.speak("Second sentence.", false).await;
    let first = {
        let conversation = Arc::clone(&conversation);
        tokio::spawn(async move { conversation.say_goodbye(Some("Thank you, goodbye.")).await })
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !conversation.farewell_queued() {
        assert!(Instant::now() < deadline, "the goodbye never began");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert!(!conversation.farewell_queued());
    assert_eq!(
        conversation.take_speech().as_deref(),
        Some("First sentence.")
    );
    assert_eq!(
        conversation.take_speech().as_deref(),
        Some("Second sentence.")
    );
    assert_eq!(conversation.take_speech(), None);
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
    assert!(
        matches!(&error, DaemonError::RelayTransport { code, .. } if code == "call_no_voice_ready"),
        "{error}"
    );
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::RingingIn,
        "voice refusal leaves the call ringing for the person"
    );
    service.decline(&ringing.call_id, person()).await.unwrap();
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Terminated,
        "the person can still hang up after the agent fails to answer"
    );
}

impl Phone {
    async fn until_ended(&self, modem_call: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.modem.get_call("0", modem_call).unwrap().state != ModemCallState::Terminated {
            assert!(Instant::now() < deadline, "the kernel never hung up");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// After the voice stopped: the call ended by the kernel, the call audio given back, the agent told.
    async fn assert_voice_stopped(
        &self,
        call_id: &str,
        modem_call: &str,
        conversation: &AgentConversation,
    ) {
        self.until_ended(modem_call).await;
        // The modem hangs up first. The kernel then releases the bridge before queuing the ended record.
        let deadline = Instant::now() + Duration::from_secs(10);
        let ended = loop {
            let ended = self.service.take_unpublished();
            if !ended.is_empty() || Instant::now() >= deadline {
                break ended;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert!(
            !self.bridge.is_bridged(modem_call),
            "microphone cut and routes given back"
        );
        assert_eq!(ended[0].call_id, call_id);
        assert_eq!(
            ended[0].state,
            CallState::Ended {
                reason: CallEndReason::VoiceStopped
            }
        );
        assert!(self.service.open_call(call_id).is_none());
        assert_eq!(
            conversation.speak("Hello?", true).await.0,
            Heard::Ended(ConversationEnd::CallEnded),
            "nothing is queued into a dead voice"
        );
        assert!(!conversation.is_agent_speaking());
    }
}

#[tokio::test]
async fn queued_speech_waits_and_the_disclosure_plays_in_full_first() {
    let phone = Phone::new("calls-agent-queue").await;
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
    let conversation = phone.service.conversation(&placed.call_id).unwrap();
    // The agent queues a two-sentence reply while the call is still dialling.
    conversation
        .speak("What are your opening hours? And on Saturday?", false)
        .await;
    let dialled = phone.modem.list_calls("0").await.unwrap().remove(0);

    phone.modem.remote_answer("0", &dialled.id).unwrap();
    phone.service.reconcile(600).await.unwrap();
    phone.until_spoken("And on Saturday?").await;
    phone.until_quiet(&conversation).await;

    assert_eq!(
        phone.voice.spoken(),
        vec![
            DISCLOSURE_OUTGOING,
            "What are your opening hours?",
            "And on Saturday?"
        ]
    );
    assert_eq!(phone.voice.sink.stop_count(), 0, "nothing was cut off");
    assert_eq!(
        phone.voice.sink.total_bytes_written(),
        3 * SENTENCE_BYTES,
        "every sentence, the disclosure first, played in full"
    );
}

#[tokio::test]
async fn the_end_of_the_calls_audio_ends_the_agents_call() {
    let phone = Phone::new("calls-agent-eof").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("", true).await })
    };

    phone.voice.close();

    assert_eq!(
        waiting.await.unwrap().0,
        Heard::Ended(ConversationEnd::CallEnded)
    );
    phone
        .assert_voice_stopped(&call_id, &modem_call, &conversation)
        .await;
}

#[tokio::test]
async fn a_broken_voice_ends_the_agents_call() {
    let phone = Phone::new("calls-agent-tts-error").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;

    let wait_failed_count = |expected: usize| {
        let tts = phone.voice.tts.clone();
        async move {
            let deadline = Instant::now() + Duration::from_secs(5);
            while tts.failed_calls.lock().unwrap().len() < expected {
                assert!(
                    Instant::now() < deadline,
                    "expected {expected} failed TTS attempts, saw {:?}",
                    tts.failed_calls.lock().unwrap()
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    };

    // 1. Transient TTS outage mid-reply: Sentence 1 plays, then TTS breaks before Sentence 2.
    //    The call stays up across multiple retries, Sentences 2 & 3 are kept in order and spoken
    //    once voice recovers, and Sentence 1 is never spoken twice.
    let hold_first = phone.voice.tts.hold("First sentence before outage.");
    let multi_turn = {
        let conversation = conversation.clone();
        tokio::spawn(async move {
            conversation
                .speak(
                    "First sentence before outage. Second sentence kept during outage. Third sentence after recovery.",
                    true,
                )
                .await
        })
    };
    let wait_first_started = Instant::now() + Duration::from_secs(5);
    while !phone
        .voice
        .tts
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|s| s == "First sentence before outage.")
    {
        assert!(
            Instant::now() < wait_first_started,
            "first sentence did not start"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Break TTS transiently before releasing sentence 1 so sentence 2 fails synthesis.
    phone
        .voice
        .tts
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    drop(hold_first);

    // Wait through 3+ failed retry attempts on sentence 2 (proving no arbitrary 3-clip hangup).
    wait_failed_count(3).await;
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Active,
        "transient TTS outage must keep the active call open across retries"
    );

    // Restore voice: sentence 2 and sentence 3 must be spoken in order without repeating sentence 1.
    phone
        .voice
        .tts
        .broken
        .store(false, std::sync::atomic::Ordering::SeqCst);
    phone.until_spoken("Third sentence after recovery.").await;
    phone.until_quiet(&conversation).await;
    let spoken = phone.voice.tts.calls.lock().unwrap().clone();
    let s1_count = spoken
        .iter()
        .filter(|s| s.as_str() == "First sentence before outage.")
        .count();
    let s2_count = spoken
        .iter()
        .filter(|s| s.as_str() == "Second sentence kept during outage.")
        .count();
    let s3_count = spoken
        .iter()
        .filter(|s| s.as_str() == "Third sentence after recovery.")
        .count();
    assert_eq!(s1_count, 1, "sentence 1 must never be repeated: {spoken:?}");
    assert_eq!(
        s2_count, 1,
        "sentence 2 must be kept and spoken once: {spoken:?}"
    );
    assert_eq!(
        s3_count, 1,
        "sentence 3 must be kept and spoken once: {spoken:?}"
    );
    phone.voice.caller_says("Got all three sentences.");
    assert_eq!(
        multi_turn.await.unwrap().0,
        Heard::Reply("Got all three sentences.".into())
    );

    // 2. A caller who speaks during a transient TTS outage interrupts the waiting sentences and
    //    their speech still reaches the agent.
    phone
        .voice
        .tts
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let failed_before_barge = phone.voice.tts.failed_calls.lock().unwrap().len();
    let barge_turn = {
        let conversation = conversation.clone();
        tokio::spawn(async move {
            conversation
                .speak("Waiting sentence that caller interrupts.", true)
                .await
        })
    };
    wait_failed_count(failed_before_barge + 1).await;
    phone.voice.caller_says("Hold on, I can hear you now.");
    assert_eq!(
        barge_turn.await.unwrap().0,
        Heard::Interrupted("Hold on, I can hear you now.".into()),
        "caller speech during transient TTS outage must interrupt and reach the agent"
    );
    phone
        .voice
        .tts
        .broken
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // 3. An unrecoverable voice error (no voice can come back, retryable=false) ends the call
    //    immediately with a clear reason.
    phone
        .voice
        .tts
        .permanent_broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let pcm_before_broken = phone.voice.sink.pcm_bytes().len();
    let (heard, _) = conversation.speak("Can I take a message?", true).await;
    assert_eq!(heard, Heard::Ended(ConversationEnd::CallEnded));
    assert_eq!(
        phone.voice.sink.pcm_bytes().len(),
        pcm_before_broken,
        "no broken audio played before ending the call"
    );
    phone
        .assert_voice_stopped(&call_id, &modem_call, &conversation)
        .await;
}

#[tokio::test]
async fn hangup_works_immediately_while_cascade_voice_is_retrying() {
    let phone = Phone::new("calls-agent-hangup-during-retry").await;
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.caller_starts(&conversation).await;

    phone
        .voice
        .tts
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("First. Second.", true).await })
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while phone.voice.tts.failed_calls.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "expected retry attempts");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let hangup_at = Instant::now();
    let ended = phone.service.hangup(&call_id, person()).await.unwrap();
    assert_eq!(
        waiting.await.unwrap().0,
        Heard::Ended(ConversationEnd::CallEnded)
    );
    assert!(
        hangup_at.elapsed() < Duration::from_secs(1),
        "Hang up during fallback voice retry took {:?}",
        hangup_at.elapsed()
    );
    assert_eq!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    );
    assert!(phone.service.open_call(&call_id).is_none());
    assert!(!phone.bridge.is_bridged(&modem_call));
    assert!(conversation.ended().is_some());
}

#[tokio::test]
async fn the_calls_time_limit_ends_the_agents_call() {
    let phone = Phone::new("calls-agent-time-limit").await;
    phone
        .service
        .update_policy(CallPolicy {
            max_call_duration_secs: MIN_CALL_DURATION_SECS,
            ..CallPolicy::default()
        })
        .unwrap();
    let (call_id, modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;

    // 30 s of call audio at 20 ms a frame.
    phone
        .voice
        .silence(MIN_CALL_DURATION_SECS as usize * 50 + 10);

    phone
        .assert_voice_stopped(&call_id, &modem_call, &conversation)
        .await;
}

#[tokio::test]
async fn a_take_over_whose_microphone_does_not_come_back_fails_and_can_be_retried() {
    struct MicOnSecondTry {
        inner: Arc<LoopbackCallBridge>,
        tries: std::sync::atomic::AtomicUsize,
    }
    impl CallAudioBridge for MicOnSecondTry {
        fn start_bridge(
            &self,
            call_id: &str,
            audio_use: CallAudioUse,
        ) -> Result<BridgeHandle, DaemonError> {
            self.inner.start_bridge(call_id, audio_use)
        }
        fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
            self.inner.stop_bridge(call_id)
        }
        fn set_audio_route(
            &self,
            call_id: &str,
            muted: bool,
            speaker: bool,
        ) -> Result<(), DaemonError> {
            self.inner.set_audio_route(call_id, muted, speaker)
        }
        fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
            if self.tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return Err(refuse(
                    "calls_mixer_failed",
                    "amixer: cannot set CDC_IF TX7 MUX",
                    true,
                ));
            }
            self.inner.hand_to_person(call_id)
        }
    }
    let dir = TestTempDir::new("calls-agent-take-over-retry");
    let loopback = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_test_bridge(
        dir.path().join("calls"),
        loopback.clone(),
        Arc::new(MicOnSecondTry {
            inner: loopback.clone(),
            tries: Default::default(),
        }),
    );
    let (modem, _) = service.test_parts();
    service.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    service
        .answer_by_agent(&ringing.call_id, binding("Take a message.", None), person())
        .await
        .unwrap();

    let error = service
        .take_over(&ringing.call_id, person())
        .await
        .unwrap_err();

    assert!(
        error.to_string().contains("microphone did not come back"),
        "{error}"
    );
    assert!(
        !error.to_string().contains("amixer"),
        "detail stays in the log"
    );
    let open = service.open_call(&ringing.call_id).unwrap();
    assert!(
        matches!(open.handler, CallHandler::Agent { .. }),
        "not a successful take-over"
    );
    assert_eq!(
        loopback.audio_use(&incoming.id),
        Some(CallAudioUse::KernelVoice)
    );

    let taken = service.take_over(&ringing.call_id, person()).await.unwrap();

    assert_eq!(taken.handler, CallHandler::Person);
    assert_eq!(loopback.audio_use(&incoming.id), Some(CallAudioUse::Person));
}

/// Row 1297 (Miguel's calls of 2026-12-16): the agent's answer lands while the caller says "hello?" again. It waits for
/// the caller's pause and is then said, before their new words are even recognized; it is never thrown away.
#[tokio::test]
async fn row_1297_an_answer_while_the_caller_talks_is_said_when_they_pause() {
    let phone = Phone::new("calls-1297-held").await;
    let (_, _, conversation) = phone
        .agent_answers("+491701234567", "Screen the call.", None)
        .await;
    phone.caller_starts(&conversation).await;
    let talking = phone
        .voice
        .caller_talks("Hello?", Duration::from_millis(1_500));
    tokio::time::sleep(Duration::from_millis(400)).await;

    let answer = "We are open until six.";
    let reply = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak(answer, true).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !phone
            .voice
            .spoken()
            .iter()
            .any(|said| said.contains(answer)),
        "not over the caller"
    );
    tokio::task::spawn_blocking(move || talking.join().unwrap())
        .await
        .unwrap();
    phone.until_spoken(answer).await;
    assert_eq!(
        reply.await.unwrap(),
        (Heard::Reply("Hello?".into()), answer.chars().count())
    );
}

/// Row 1297 (review of fe00ecd8a7): the caller says "Hello?", pauses and says it again while the agent is slow, so the
/// first "Hello?" is recognized while the answer is held for the second. The held answer is still said at the pause,
/// and the newer words reach the agent with the real count of what was said.
#[tokio::test]
async fn row_1297_a_held_answer_is_said_after_newer_caller_words_arrive() {
    let conversation = AgentConversation::new(
        "call-1297".into(),
        "session-1297".into(),
        "agent-1".into(),
        "Screen the call.".into(),
        Box::new(|| {}),
    );
    conversation.caller_said("Hello.".into());
    assert_eq!(
        conversation.speak("", true).await,
        (Heard::Reply("Hello.".into()), 0)
    );
    let answer = "We are open until six.";
    let reply = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak(answer, true).await })
    };
    while !conversation.is_agent_speaking() {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        conversation.take_speech_after_caller(true),
        None,
        "held while the caller talks"
    );
    conversation.caller_said("Hello?".into());
    assert_eq!(
        conversation.take_speech_after_caller(false),
        Some(answer.to_string()),
        "said at the caller's pause"
    );
    assert_eq!(
        reply.await.unwrap(),
        (Heard::Reply("Hello?".into()), answer.chars().count())
    );
}

/// Row 1297: a call that ends before held words play never reports them as said.
#[tokio::test]
async fn row_1297_words_cut_by_the_end_of_the_call_are_not_reported_as_said() {
    let conversation = AgentConversation::new(
        "call-1297-end".into(),
        "session-1297".into(),
        "agent-1".into(),
        "Screen the call.".into(),
        Box::new(|| {}),
    );
    conversation.caller_said("Hello.".into());
    conversation.speak("", true).await;
    let reply = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("We are open until six.", true).await })
    };
    while !conversation.is_agent_speaking() {
        tokio::task::yield_now().await;
    }
    conversation.end(ConversationEnd::PersonTookOver);
    assert_eq!(
        reply.await.unwrap(),
        (Heard::Ended(ConversationEnd::PersonTookOver), 0)
    );
}

/// Row 1334: Miguel's 17 December call ran on the cascade and its record had no response timing, so nobody could
/// say which step made the reply late. A cascade call now times every step it has, like the live voice: the end of
/// the caller's speech, the voice detector's endpoint, recognition, the words reaching the agent, the agent's words,
/// the first synthesized audio and the first audio on the line.
#[tokio::test]
async fn row_1334_a_cascade_call_times_each_step_from_the_callers_words_to_the_reply_on_the_line() {
    let phone = Phone::new("calls-agent-cascade-timing").await;
    let (_call_id, _modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message for the person.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;
    let waiting = {
        let conversation = conversation.clone();
        tokio::spawn(async move { conversation.speak("", true).await })
    };
    phone
        .voice
        .caller_says("This is Anna. Please call me back.");
    let (heard, _) = waiting.await.unwrap();
    assert_eq!(
        heard,
        Heard::Reply("This is Anna. Please call me back.".into())
    );
    let (_, spoken) = conversation
        .speak("Thank you, Anna, I will pass it on.", false)
        .await;
    assert!(spoken > 0, "the reply is queued");
    phone.until_spoken("I will pass it on.").await;
    phone.until_quiet(&conversation).await;

    let timing = conversation
        .voice_timing()
        .expect("a cascade call records its response timing");
    assert_eq!(timing.replies, 1, "{timing:?}");
    assert!(
        timing.greetings >= 1,
        "the disclosure counts as a greeting: {timing:?}"
    );
    let has = |from: CallVoiceStage, to: CallVoiceStage| {
        timing.stages.iter().any(|stage| {
            stage.from == from && stage.to == to && stage.count == 1 && stage.p50_ms.is_some()
        })
    };
    for (from, to) in [
        (CallVoiceStage::SpeechEnd, CallVoiceStage::Endpoint),
        (CallVoiceStage::Endpoint, CallVoiceStage::Recognized),
        (CallVoiceStage::Recognized, CallVoiceStage::Delivered),
        (CallVoiceStage::Delivered, CallVoiceStage::ModelFirstToken),
        (
            CallVoiceStage::ModelFirstToken,
            CallVoiceStage::SynthFirstAudio,
        ),
        (
            CallVoiceStage::SynthFirstAudio,
            CallVoiceStage::FirstAudioOut,
        ),
        (CallVoiceStage::SpeechEnd, CallVoiceStage::FirstAudioOut),
    ] {
        assert!(has(from, to), "{from:?} -> {to:?} missing: {timing:?}");
    }
}

#[tokio::test]
async fn take_over_while_dialing_or_ringing_out_hands_microphone_to_person_and_skips_agent_voice_on_answer(
) {
    for target_state in [ModemCallState::Dialing, ModemCallState::RingingOut] {
        let phone = Phone::new("calls-agent-takeover-outgoing").await;
        let PlaceOutcome::Placed(placed) = phone
            .service
            .place_for_agent(
                "+491701234567",
                binding("Ask for the opening hours.", None),
                person(),
            )
            .await
            .unwrap()
        else {
            panic!("dialled");
        };
        let dialled = phone.modem.list_calls("0").await.unwrap().remove(0);
        if target_state == ModemCallState::RingingOut {
            phone
                .modem
                .set_call_state("0", &dialled.id, ModemCallState::RingingOut)
                .unwrap();
            let changed = phone.service.reconcile(600).await.unwrap();
            assert_eq!(changed[0].state, CallState::RingingOut);
        }
        let conversation = phone.service.conversation(&placed.call_id).unwrap();
        assert_eq!(
            phone.bridge.audio_use(&dialled.id),
            Some(CallAudioUse::KernelVoice)
        );

        let taken = phone
            .service
            .take_over(&placed.call_id, person())
            .await
            .unwrap();
        assert_eq!(taken.handler, CallHandler::Person);
        assert_eq!(taken.audio_owner, Some(CallAudioOwner::Phone));
        assert_eq!(
            taken.state,
            if target_state == ModemCallState::RingingOut {
                CallState::RingingOut
            } else {
                CallState::Dialing
            }
        );
        assert_eq!(conversation.ended(), Some(ConversationEnd::PersonTookOver));
        assert_eq!(
            phone.bridge.audio_use(&dialled.id),
            Some(CallAudioUse::Person),
            "handset microphone restored immediately on outgoing take over"
        );

        // When the callee answers after the person took over, the call becomes active for the
        // person and the agent voice must never start.
        phone.modem.remote_answer("0", &dialled.id).unwrap();
        let changed = phone.service.reconcile(600).await.unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].state, CallState::Active);
        assert_eq!(changed[0].handler, CallHandler::Person);
        assert!(!changed[0].audit.disclosure_played);
        assert_eq!(
            phone.voice.opened(),
            0,
            "agent voice must not start after person took over during {target_state:?}"
        );
    }
}

#[tokio::test]
async fn row_1425_hand_to_agent_cuts_handset_mic_switches_handler_and_round_trips_with_take_over() {
    let phone = Phone::new("calls-1425-hand-to-agent").await;
    let (ringing, modem_call_id) = phone.ring("+491701234567").await;
    let call_id = ringing.call_id;

    // Person answers first: handset microphone is active and handler is Person.
    let answered = phone.service.answer(&call_id, person()).await.unwrap();
    phone.service.audio_settled().await;
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(answered.handler, CallHandler::Person);
    assert_eq!(
        phone.bridge.audio_use(&modem_call_id),
        Some(CallAudioUse::Person)
    );

    // Hand to agent mid-call: cuts handset mic, switches handler/audio_owner to Agent, plays disclosure.
    let (handed, conversation) = phone
        .service
        .hand_to_agent(
            &call_id,
            binding(
                "Help the caller finish scheduling.",
                Some("I'm taking over from here."),
            ),
            person(),
        )
        .await
        .unwrap();
    assert!(
        matches!(handed.handler, CallHandler::Agent { ref agent_id, .. } if agent_id == "agent-1"),
        "handler must become Agent: {handed:?}"
    );
    assert_eq!(
        handed.audio_owner,
        Some(crate::local::CallAudioOwner::Agent)
    );
    assert_eq!(
        phone.bridge.audio_use(&modem_call_id),
        Some(CallAudioUse::KernelVoice),
        "handset microphone must be cut when handed to agent"
    );
    phone.until_spoken("I'm taking over from here.").await;
    phone.until_quiet(&conversation).await;
    conversation.note("First segment note: caller asked for callback.");
    conversation.record_tool("chariox.call.note");

    // Duplicate hand_to_agent while already agent-handled must be refused cleanly.
    let dup = phone
        .service
        .hand_to_agent(&call_id, binding("Duplicate handoff.", None), person())
        .await
        .err()
        .expect("already-agent call must refuse hand_to_agent");
    assert!(
        matches!(dup, crate::DaemonError::RelayTransport { ref code, .. } if code == "call_already_agent"),
        "expected call_already_agent, got {dup:?}"
    );

    // Take over returns call to Person and restores handset mic.
    let taken = phone.service.take_over(&call_id, person()).await.unwrap();
    assert_eq!(taken.handler, CallHandler::Person);
    assert_eq!(taken.audio_owner, Some(crate::local::CallAudioOwner::Phone));
    assert_eq!(
        phone.bridge.audio_use(&modem_call_id),
        Some(CallAudioUse::Person)
    );
    let before_second_handoff = phone.service.lines(&call_id, 0);
    let cursor = before_second_handoff
        .last()
        .expect("first segment must record transcript lines")
        .seq;

    // Handing back to the agent a second time must preserve earlier transcript lines and keep seq monotonic.
    let (handed_again, conversation_two) = phone
        .service
        .hand_to_agent(
            &call_id,
            binding("Take a final message.", Some("I'm back on the line.")),
            person(),
        )
        .await
        .unwrap();
    assert!(matches!(handed_again.handler, CallHandler::Agent { .. }));
    assert_eq!(
        phone.bridge.audio_use(&modem_call_id),
        Some(CallAudioUse::KernelVoice)
    );
    phone.until_spoken("I'm back on the line.").await;
    conversation_two.note("Second segment note: confirmed callback number.");

    let full_lines = phone.service.lines(&call_id, 0);
    assert!(
        full_lines.windows(2).all(|pair| pair[0].seq < pair[1].seq),
        "transcript sequence must stay strictly monotonic across repeated handoffs: {full_lines:?}"
    );
    for expected in [
        "I'm taking over from here.",
        "First segment note: caller asked for callback.",
        "The person took over the call.",
        "The person let the agent take over.",
        "I'm back on the line.",
        "Second segment note: confirmed callback number.",
    ] {
        assert!(
            full_lines.iter().any(|line| line.text.contains(expected)),
            "expected {expected:?} in combined transcript: {full_lines:?}"
        );
    }
    let incremental = phone.service.lines(&call_id, cursor);
    assert!(
        incremental
            .iter()
            .any(|line| line.text.contains("I'm back on the line.")),
        "reader keeping pre-handoff cursor {cursor} must see segment 2 lines immediately: {incremental:?}"
    );
    assert!(
        incremental.iter().any(|line| line
            .text
            .contains("Second segment note: confirmed callback number.")),
        "reader keeping pre-handoff cursor {cursor} must see segment 2 notes: {incremental:?}"
    );
    assert!(
        phone
            .service
            .agent_tools_used(&call_id)
            .iter()
            .any(|tool| tool == "chariox.call.note"),
        "tools recorded in segment 1 must be preserved across repeated handoffs"
    );
    phone.service.hangup(&call_id, person()).await.unwrap();
}

/// The person's muted microphone and the muted agent are two things: neither carries over at the hand-over (row 1845).
#[tokio::test]
async fn row_1845_each_part_of_the_call_has_its_own_mute() {
    let phone = Phone::new("calls-1845-mutes").await;
    let (ringing, modem_call_id) = phone.ring("+491701234567").await;
    let call_id = ringing.call_id;
    phone.service.answer(&call_id, person()).await.unwrap();
    phone.service.audio_settled().await;
    for (own, agent) in [(false, true), (true, false), (true, true), (false, false)] {
        phone
            .service
            .set_audio_route(&call_id, own, true)
            .await
            .unwrap();
        let (handed, conversation) = phone
            .service
            .hand_to_agent(&call_id, binding("Help the caller.", None), person())
            .await
            .unwrap();
        assert!(!handed.audio.muted, "the agent starts heard: {own}");
        assert!(handed.audio.speaker, "the loudspeaker stays");
        assert!(!conversation.is_muted());
        assert_eq!(
            phone.bridge.audio_route(&modem_call_id),
            Some((false, true))
        );
        phone
            .service
            .set_audio_route(&call_id, agent, true)
            .await
            .unwrap();
        assert_eq!(conversation.is_muted(), agent);
        let taken = phone.service.take_over(&call_id, person()).await.unwrap();
        assert_eq!(taken.audio.muted, own, "own {own}, agent {agent}");
        assert_eq!(phone.bridge.audio_route(&modem_call_id), Some((own, true)));
    }
    phone.service.hangup(&call_id, person()).await.unwrap();
}

/// What the agent says goes to the caller and to the person's phone, the same sound once each; a take-over stops both.
#[tokio::test]
async fn row_1845_the_person_hears_what_the_agent_tells_the_caller() {
    let phone = Phone::new("calls-1845-hears").await;
    let ear = Arc::new(BufferCallAudioSink::new());
    *phone.voice.person.lock().unwrap() = Some(ear.clone());
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.until_quiet(&conversation).await;
    assert!(ear.total_bytes_written() > 0);
    phone.service.take_over(&call_id, person()).await.unwrap();
    assert_eq!(ear.pcm_bytes(), phone.voice.sink.pcm_bytes());
    assert_eq!(ear.stop_count(), phone.voice.sink.stop_count());
}

/// The caller's side of the line with the time of its last sound and of the stop that cut it.
#[derive(Default)]
struct TimedLine {
    frames: std::sync::atomic::AtomicUsize,
    last: std::sync::Mutex<(Option<Instant>, Option<Instant>)>,
}

impl CallAudioSink for TimedLine {
    fn write_16khz_pcm(&self, _pcm: &[u8]) -> Result<(), crate::DaemonError> {
        self.frames
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.last.lock().unwrap().0 = Some(Instant::now());
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), crate::DaemonError> {
        self.last.lock().unwrap().1 = Some(Instant::now());
        Ok(())
    }
}

/// "Mute agent" in the middle of a sentence: the caller hears nothing more within 0.2 s of the press, while the person
/// hears the sentence to its end; what the agent says next waits for the unmute (row 1845).
#[tokio::test]
async fn row_1845_a_muted_agent_is_silent_for_the_caller_at_once() {
    use std::sync::atomic::Ordering::SeqCst;
    let phone = Phone::new("calls-1845-mute-time").await;
    let line = Arc::new(TimedLine::default());
    let ear = Arc::new(BufferCallAudioSink::new());
    phone.voice.set_sink_override(line.clone());
    *phone.voice.person.lock().unwrap() = Some(ear.clone());
    let (call_id, _, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    let mut taken = Vec::new();
    for turn in 0..5 {
        // The agent speaks once the caller has answered what it said before.
        phone.caller_starts(&conversation).await;
        let (sent, heard) = (line.frames.load(SeqCst), ear.total_bytes_written());
        conversation
            .speak(&format!("Sentence number {turn}."), false)
            .await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while line.frames.load(SeqCst) < sent + 3 {
            assert!(Instant::now() < deadline, "the agent never spoke");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let pressed = Instant::now();
        phone
            .service
            .set_audio_route(&call_id, true, false)
            .await
            .unwrap();
        let silent_at = line.frames.load(SeqCst);
        while ear.total_bytes_written() < heard + SENTENCE_BYTES {
            assert!(Instant::now() < deadline, "the person lost the sentence");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            line.frames.load(SeqCst),
            silent_at,
            "no sound reaches the caller after the mute"
        );
        let (last, stop) = *line.last.lock().unwrap();
        let (last, stop) = (last.unwrap(), stop.unwrap());
        assert!(stop >= last, "the cut comes after the last sound");
        taken.push(stop.duration_since(pressed));
        assert_eq!(
            ear.total_bytes_written() - heard,
            SENTENCE_BYTES,
            "the person hears the sentence out"
        );
        phone
            .service
            .set_audio_route(&call_id, false, false)
            .await
            .unwrap();
    }
    taken.sort();
    println!("press to silence on the line: {taken:?}");
    assert!(taken[2] < Duration::from_millis(200), "{taken:?}");
    phone.service.hangup(&call_id, person()).await.unwrap();
}

#[tokio::test]
async fn row_1425_hand_to_agent_refuses_non_active_and_ended_calls() {
    let phone = Phone::new("calls-1425-refusals").await;
    let (ringing, _) = phone.ring("+491701234567").await;
    let call_id = ringing.call_id;

    let ringing_err = phone
        .service
        .hand_to_agent(&call_id, binding("Take over.", None), person())
        .await
        .err()
        .expect("ringing call must refuse hand_to_agent");
    assert!(
        matches!(ringing_err, crate::DaemonError::RelayTransport { ref code, .. } if code == "call_not_active"),
        "expected call_not_active, got {ringing_err:?}"
    );

    phone.service.decline(&call_id, person()).await.unwrap();
    let ended_err = phone
        .service
        .hand_to_agent(&call_id, binding("Take over.", None), person())
        .await
        .err()
        .expect("ended call must refuse hand_to_agent");
    assert!(
        matches!(ended_err, crate::DaemonError::RelayTransport { ref code, .. } if code == "call_not_found"),
        "expected call_not_found, got {ended_err:?}"
    );
}

/// Row 1245: Cascade `call.speak()` must wake TTS synthesis immediately via notify (no up-to-20 ms
/// poll lag) and flush the first due audio frames right when synthesis completes (no second up-to-
/// 20 ms tick wait).
#[tokio::test]
async fn row_1245_cascade_wakes_immediately_on_speak_and_flushes_first_audio_without_tick_wait() {
    let phone = Phone::new("calls-agent-cascade-flush").await;
    let (_call_id, _modem_call, conversation) = phone
        .agent_answers("+491701234567", "Answer concisely.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;

    // Stagger 5 cascade turns across non-multiples of the 20 ms playback tick so a tick-aligned
    // loop reliably waits 10..19 ms on both ModelFirstToken -> SynthFirstAudio and
    // SynthFirstAudio -> FirstAudioOut.
    for (idx, stagger_ms) in [7_u64, 13, 17, 11, 15].into_iter().enumerate() {
        let waiting = {
            let conversation = conversation.clone();
            tokio::spawn(async move { conversation.speak("", true).await })
        };
        phone
            .voice
            .caller_says(&format!("Cascade turn {idx} question."));
        let (heard, _) = waiting.await.unwrap();
        assert_eq!(heard, Heard::Reply(format!("Cascade turn {idx} question.")));
        tokio::time::sleep(Duration::from_millis(stagger_ms)).await;
        let reply_text = format!("Cascade turn {idx} answer.");
        let (_, spoken) = conversation.speak(&reply_text, false).await;
        assert!(spoken > 0, "turn {idx} reply must queue");
        phone.until_spoken(&reply_text).await;
        phone.until_quiet(&conversation).await;
    }

    let timing = conversation
        .voice_timing()
        .expect("cascade recorded per-turn timing");
    assert_eq!(timing.replies, 5, "{timing:?}");
    assert_eq!(timing.interrupted, 0, "{timing:?}");

    // Row 2184: judge the middle value (`p50_ms`) across the 5 staggered turns rather than
    // `p95_ms` (which for 5 samples is the maximum and flakes on a single busy-host scheduling
    // stall); clock-free proof of immediate notify wake + flush lives in
    // `row1037_tests::row_2184_cascade_wakes_and_flushes_first_audio_without_playback_tick`.
    let stage_p50 = |from: CallVoiceStage, to: CallVoiceStage| {
        let stage = timing
            .stages
            .iter()
            .find(|stage| stage.from == from && stage.to == to)
            .unwrap_or_else(|| panic!("missing stage {from:?} -> {to:?}: {timing:?}"));
        assert_eq!(stage.count, 5, "stage {from:?} -> {to:?}: {timing:?}");
        stage.p50_ms.unwrap_or(u64::MAX)
    };
    let model_to_synth = stage_p50(
        CallVoiceStage::ModelFirstToken,
        CallVoiceStage::SynthFirstAudio,
    );
    let synth_to_out = stage_p50(
        CallVoiceStage::SynthFirstAudio,
        CallVoiceStage::FirstAudioOut,
    );
    assert!(
        model_to_synth <= 8,
        "call.speak() must wake TTS without waiting for a 20 ms tick: p50={model_to_synth}ms ({timing:?})"
    );
    assert!(
        synth_to_out <= 8,
        "first synthesized cascade audio must flush without waiting for a 20 ms tick: p50={synth_to_out}ms ({timing:?})"
    );
}

/// Row 1981: who waits for the agent. The cascade needs it for every answer; a live voice answers the caller itself
/// and needs the agent only for its own open question.
#[tokio::test]
async fn row_1981_a_caller_waits_for_the_agent_only_while_no_answer_is_on_its_way() {
    let phone = Phone::new("call-agent-1981-waits").await;
    let (_, _, conversation) = phone
        .agent_answers("+12025550184", "Take a message.", None)
        .await;
    conversation.set_speaking(false, Some(false));
    assert!(!conversation.caller_waits_for_the_agent());

    conversation.caller_said("Hello?".into());
    assert!(conversation.caller_waits_for_the_agent());
    conversation.set_speaking(false, Some(true));
    assert!(
        !conversation.caller_waits_for_the_agent(),
        "a caller who still talks is not waiting"
    );
    conversation.set_speaking(false, Some(false));

    conversation.set_live(true);
    assert!(
        !conversation.caller_waits_for_the_agent(),
        "the live voice answers the caller itself"
    );
    let asking = {
        let conversation = Arc::clone(&conversation);
        tokio::spawn(async move { conversation.ask("Is Friday free?").await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !conversation.caller_waits_for_the_agent() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("an open question waits for the agent");
    asking.abort();
    let _ = asking.await;
    assert!(
        !conversation.caller_waits_for_the_agent(),
        "nobody waits for the answer any more"
    );
}

#[tokio::test]
async fn row_2265_agent_hang_up_busy_keeps_conversation_open_and_retry_ends_call() {
    let phone = Phone::new("calls-agent-2265-busy").await;
    let (call_id, _modem_call, conversation) = phone
        .agent_answers("+491701234567", "Take a message.", None)
        .await;
    phone.until_quiet(&conversation).await;

    // Simulate Mute, Speaker, or another in-flight call action holding the call busy.
    phone
        .service
        .begin_action(&call_id, |_| Ok(()))
        .expect("concurrent call action holds busy");

    let error = phone
        .service
        .agent_hang_up(&call_id, Some("Goodbye for now."), "Nobody took the call.")
        .await
        .err()
        .expect("hang-up while another action runs must fail with call_busy");
    assert!(
        matches!(
            &error,
            DaemonError::RelayTransport {
                code,
                retryable: true,
                ..
            } if code == "call_busy"
        ),
        "expected retryable call_busy, got {error:?}"
    );
    assert_eq!(
        conversation.ended(),
        None,
        "a busy hang-up refusal must not prematurely end the conversation"
    );
    assert!(
        phone.service.open_call(&call_id).is_some(),
        "call is still open while busy action runs"
    );

    // Concurrent action finishes; retrying hang-up without repeating farewell closes the call.
    phone.service.finish_action(&call_id, None);
    let outcome = phone
        .service
        .agent_hang_up(&call_id, None, "Nobody took the call.")
        .await
        .expect("retry after busy clears must hang up the call");
    match outcome {
        AgentHangUp::Ended(snapshot) => {
            assert!(matches!(snapshot.state, CallState::Ended { .. }));
            assert_eq!(
                snapshot.audit.summary.as_deref(),
                Some("Nobody took the call.")
            );
        }
        AgentHangUp::AlreadyEnded => {
            panic!("retry must hang up the still-open call, not claim AlreadyEnded")
        }
    }
    assert!(
        phone.service.open_call(&call_id).is_none(),
        "call must no longer be open after busy retry"
    );
    assert_eq!(
        phone
            .voice
            .spoken()
            .iter()
            .filter(|line| line.contains("Goodbye for now."))
            .count(),
        1,
        "farewell must be spoken exactly once"
    );
}

#[test]
fn row_2269_provider_failure_wins_the_race_to_queue_a_farewell() {
    let conversation = AgentConversation::new(
        "call-2269-handover".into(),
        "session-2269".into(),
        "agent-1".into(),
        "Take a message.".into(),
        Box::new(|| {}),
    );
    // The provider can fail after say_goodbye checked the call but before it
    // acquires the speech queue. Only the handover line belongs in the queue.
    assert!(conversation.agent_failed("The call agent stopped responding."));
    conversation.queue_farewell(Farewell::Agent("Thanks, goodbye."));
    assert_eq!(
        conversation.take_speech_after_caller(false).as_deref(),
        Some("One moment, please.")
    );
    assert_eq!(conversation.take_speech_after_caller(false), None);
    assert!(!conversation.farewell_queued());
    assert!(conversation.ended().is_none());
}

#[tokio::test]
async fn row_2269_provider_failure_during_say_goodbye_never_queues_farewell() {
    let phone = Phone::new("calls-agent-2269-failed-during-goodbye").await;
    let (_call_id, _modem_call, conversation) = phone
        .agent_answers("+12025550199", "Take a message.", None)
        .await;
    phone.until_quiet(&conversation).await;

    // Caller starts speaking so `say_goodbye` enters `caller_goes_on` wait.
    conversation.hold_caller_turn_for_test();
    let goodbye_task = {
        let conversation = Arc::clone(&conversation);
        tokio::spawn(async move { conversation.say_goodbye(Some("Thanks, goodbye!")).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !conversation.waiting_for_caller_at_hangup() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("hang_up waiting for the caller");

    // Provider fails mid-wait: kernel takes over with "One moment, please." for handover.
    assert!(conversation.agent_failed("The call agent stopped responding."));
    assert_eq!(goodbye_task.await.unwrap(), None);

    phone.until_spoken("One moment, please.").await;
    phone.until_quiet(&conversation).await;
    let spoken = phone.voice.spoken();
    assert!(
        !spoken.iter().any(|line| line.contains("Thanks, goodbye")),
        "provider failure during say_goodbye must never queue the agent's farewell behind handover: {spoken:?}"
    );
    assert!(conversation.has_agent_failed());
    assert!(
        conversation.ended().is_none(),
        "provider failure during say_goodbye must keep the call open for handover"
    );

    // Case B: provider fails while say_goodbye is already inside its playback wait loop.
    let phone_b = Phone::new("calls-agent-2269-failed-during-goodbye-wait").await;
    let (_call_id_b, _modem_call_b, conv_b) = phone_b
        .agent_answers("+12025550198", "Take a message.", None)
        .await;
    phone_b.until_quiet(&conv_b).await;
    let release = phone_b.voice.tts.hold("See you later.");
    let goodbye_b = {
        let conv_b = Arc::clone(&conv_b);
        tokio::spawn(async move { conv_b.say_goodbye(Some("See you later.")).await })
    };
    phone_b.until_spoken("See you later.").await;
    assert!(conv_b.agent_failed("The call agent stopped responding."));
    let _ = release.send(());
    assert_eq!(goodbye_b.await.unwrap(), None);
    phone_b.until_spoken("One moment, please.").await;
    assert!(conv_b.has_agent_failed());
    assert!(
        conv_b.ended().is_none(),
        "provider failure during goodbye playback wait must keep the call open for handover"
    );
}

#[test]
fn row2498_sentence_not_said_records_transcript_note_and_delivers_once_to_agent() {
    let conversation = AgentConversation::new(
        "call-2498-unsaid".into(),
        "session-2498".into(),
        "agent-1".into(),
        "Answer the call.".into(),
        Box::new(|| {}),
    );
    conversation.sentence_not_said("Timed out first.");
    conversation.sentence_not_said("   ");
    conversation.sentence_not_said("Empty second.");

    let unsaid = conversation.take_unsaid_sentences();
    assert_eq!(
        unsaid,
        vec!["Timed out first.".to_string(), "Empty second.".to_string()]
    );
    assert!(
        conversation.take_unsaid_sentences().is_empty(),
        "unsaid sentences are delivered once per speak result"
    );
    let notes: Vec<String> = conversation
        .live_lines()
        .into_iter()
        .filter(|line| line.speaker == crate::local::CallTranscriptSpeaker::Note)
        .map(|line| line.text)
        .collect();
    assert_eq!(
        notes,
        vec![
            "Could not speak sentence: Timed out first.".to_string(),
            "Could not speak sentence: Empty second.".to_string(),
        ]
    );
}

#[tokio::test]
async fn row_2259_hangup_preempts_take_over_and_leaves_no_audio_open() {
    use super::modem::ModemBackend as _;

    let phone = Phone::new("calls-2259-hangup-take-over").await;
    let (call_id, modem_call_id, _conversation) = phone
        .agent_answers("+15550199", "Take a message.", Some("Hello there."))
        .await;
    let (entered_rx, release_tx) = phone.bridge.pause_next_hand_over();

    let take_over_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move { service.take_over(&id, person()).await })
    };
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("take_over should reach bridge.hand_over")
    })
    .await
    .unwrap();

    // Hang up MUST succeed immediately while take_over is still blocked on the slow audio bridge.
    let started = Instant::now();
    let ended = tokio::time::timeout(
        Duration::from_secs(2),
        phone.service.hangup(&call_id, person()),
    )
    .await
    .expect("hangup must not wait on slow take_over audio")
    .expect("hangup must preempt take_over instead of returning call_busy");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "hangup took {:?}",
        started.elapsed()
    );
    assert!(
        matches!(
            ended.state,
            CallState::Ended {
                reason: CallEndReason::HungUp,
                ..
            }
        ),
        "expected HungUp ended state, got {:?}",
        ended.state
    );
    assert_eq!(ended.audit.ended_by, Some(person()));
    assert!(
        phone.service.open_call(&call_id).is_none(),
        "call must no longer be open after hangup"
    );
    let modem_calls = phone.modem.list_calls("0").await.unwrap();
    assert!(
        modem_calls.iter().all(|c| {
            c.id != modem_call_id || c.state == super::modem::ModemCallState::Terminated
        }),
        "modem call must be terminated immediately: {modem_calls:?}"
    );

    // Release slow take_over: nothing comes back and no sound path stays open.
    let _ = release_tx.send(());
    let take_over_res = take_over_task.await.unwrap();
    assert!(
        take_over_res.is_err(),
        "preempted take_over must fail cleanly after hangup, got {take_over_res:?}"
    );
    phone.service.audio_settled().await;
    assert!(
        !phone.bridge.is_bridged(&modem_call_id),
        "no sound path may stay open after preempted take_over settles"
    );
    assert!(
        phone.service.open_call(&call_id).is_none(),
        "ended call must never come back after preempted take_over settles"
    );
}

#[tokio::test]
async fn row_2259_hangup_preempts_hand_to_agent_during_audio_cut_and_closes_voice() {
    use super::modem::ModemBackend as _;

    let phone = Phone::new("calls-2259-hangup-hand-to-agent-cut").await;
    let (ringing, modem_call_id) = phone.ring("+15550198").await;
    let call_id = ringing.call_id;
    let answered = phone.service.answer(&call_id, person()).await.unwrap();
    phone.service.audio_settled().await;
    assert_eq!(answered.state, CallState::Active);

    let (entered_rx, release_tx) = phone.bridge.pause_next_hand_over();
    let hand_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move {
            service
                .hand_to_agent(
                    &id,
                    binding("Handle the call.", Some("I am taking over now.")),
                    person(),
                )
                .await
        })
    };
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hand_to_agent should reach bridge.hand_over audio cut")
    })
    .await
    .unwrap();

    // Hang up MUST succeed immediately while hand_to_agent is blocked in bridge.hand_over.
    let ended = tokio::time::timeout(
        Duration::from_secs(2),
        phone.service.hangup(&call_id, person()),
    )
    .await
    .expect("hangup must not wait on slow hand_to_agent audio cut")
    .expect("hangup must preempt hand_to_agent instead of returning call_busy");
    assert!(matches!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp,
            ..
        }
    ));
    assert_eq!(ended.audit.ended_by, Some(person()));
    let modem_calls = phone.modem.list_calls("0").await.unwrap();
    assert!(
        modem_calls.iter().all(|c| {
            c.id != modem_call_id || c.state == super::modem::ModemCallState::Terminated
        }),
        "modem call must be terminated immediately: {modem_calls:?}"
    );

    // Release slow hand_to_agent: voice must never open, nothing spoken, no bridge left open.
    let _ = release_tx.send(());
    let hand_res = hand_task.await.unwrap();
    assert!(
        hand_res.is_err(),
        "preempted hand_to_agent must fail cleanly after hangup"
    );
    phone.service.audio_settled().await;
    assert!(
        !phone.bridge.is_bridged(&modem_call_id),
        "no sound path may stay open after preempted hand_to_agent"
    );
    assert!(
        phone.voice.spoken().is_empty(),
        "preempted hand_to_agent must not open voice or speak: {:?}",
        phone.voice.spoken()
    );
    assert!(phone.service.open_call(&call_id).is_none());
}

#[tokio::test]
async fn row_2259_double_hangup_only_ends_call_once() {
    let phone = Phone::new("calls-2259-double-hangup").await;
    let (ringing, modem_call_id) = phone.ring("+15550197").await;
    let call_id = ringing.call_id;
    let _ = phone.service.answer(&call_id, person()).await.unwrap();
    phone.service.audio_settled().await;

    let (first, second) = tokio::join!(
        phone.service.hangup(&call_id, person()),
        phone.service.hangup(&call_id, person()),
    );
    let (ok, err) = match (first, second) {
        (Ok(ok), Err(err)) | (Err(err), Ok(ok)) => (ok, err),
        other => panic!("expected exactly one hangup success and one refusal, got {other:?}"),
    };
    assert!(matches!(
        ok.state,
        CallState::Ended {
            reason: CallEndReason::HungUp,
            ..
        }
    ));
    assert_eq!(ok.audit.ended_by, Some(person()));
    assert!(
        matches!(err, crate::DaemonError::RelayTransport { ref code, .. } if code == "call_busy" || code == "call_not_found"),
        "expected call_busy or call_not_found on duplicate hangup, got {err:?}"
    );
    phone.service.audio_settled().await;
    assert!(!phone.bridge.is_bridged(&modem_call_id));
}

#[tokio::test]
async fn row_2259_agent_hang_up_farewell_does_not_preempt_take_over() {
    let phone = Phone::new("calls-2259-agent-hangup-vs-takeover").await;
    let (call_id, modem_call_id, conversation) = phone
        .agent_answers("+15550196", "Take a message.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;

    // Hold the agent's farewell in TTS so agent_hang_up waits in finish_speaking.
    let farewell = "Goodbye for now.";
    let release_tts = phone.voice.tts.hold(farewell);
    let agent_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move {
            service
                .agent_hang_up(&id, Some(farewell), "Agent tried to wrap up.")
                .await
        })
    };
    phone.until_spoken(farewell).await;

    // Pause take_over in bridge.hand_over so take_over holds CallAction::Preemptable across the
    // moment agent_hang_up wakes from finish_speaking.
    let (entered_rx, release_hand_over) = phone.bridge.pause_next_hand_over();
    let take_over_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move { service.take_over(&id, person()).await })
    };

    // Wait for take_over to mark PersonTookOver, then unblock TTS so join_voice reaches hand_over.
    let deadline = Instant::now() + Duration::from_secs(5);
    while conversation.ended() != Some(ConversationEnd::PersonTookOver) {
        assert!(
            Instant::now() < deadline,
            "take_over should mark PersonTookOver"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(release_tts);

    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("take_over should reach bridge.hand_over")
    })
    .await
    .unwrap();

    // Agent's hang-up must fail with call_person_on_call and leave the call alive for the person.
    let agent_res = tokio::time::timeout(Duration::from_secs(5), agent_task)
        .await
        .expect("agent_hang_up should finish promptly once taken over")
        .unwrap();
    match agent_res {
        Err(crate::DaemonError::RelayTransport { ref code, .. })
            if code == "call_person_on_call" => {}
        Err(other) => panic!(
            "expected call_person_on_call when person takes over during farewell, got {other:?}"
        ),
        Ok(_) => panic!("agent_hang_up must not succeed when the person took over during farewell"),
    }
    assert!(
        phone.service.open_call(&call_id).is_some(),
        "call must remain open while take_over is still running"
    );

    // Release bridge.hand_over: take_over succeeds and the call becomes the person's.
    let _ = release_hand_over.send(());
    let taken = take_over_task
        .await
        .unwrap()
        .expect("person take_over must succeed");
    assert_eq!(taken.state, CallState::Active);
    assert_eq!(taken.handler, CallHandler::Person);
    assert_eq!(taken.audio_owner, Some(CallAudioOwner::Phone));
    assert_eq!(
        phone.bridge.audio_use(&modem_call_id),
        Some(CallAudioUse::Person)
    );
    let modem_call = phone.modem.get_call("0", &modem_call_id).unwrap();
    assert_ne!(
        modem_call.state,
        super::modem::ModemCallState::Terminated,
        "modem call must stay active for the person"
    );

    // Clean up: person can still hang up normally afterwards.
    phone.service.hangup(&call_id, person()).await.unwrap();
}

#[tokio::test]
async fn row_2259_person_hangup_during_agent_farewell_keeps_transcript_and_allows_summary_retry() {
    let phone = Phone::new("calls-2259-person-hangup-during-farewell").await;
    let (call_id, _modem_call_id, conversation) = phone
        .agent_answers("+15550195", "Take a message.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;

    // Hold the agent's farewell in TTS so agent_hang_up waits in finish_speaking.
    let farewell = "Thanks for calling, goodbye.";
    let release_tts = phone.voice.tts.hold(farewell);
    let agent_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move {
            service
                .agent_hang_up(&id, Some(farewell), "Caller left a message.")
                .await
        })
    };
    phone.until_spoken(farewell).await;

    // Hold the person's hang-up on the modem so end_tracked sets CallEnded on the conversation
    // while the final ended record has not finished publishing yet.
    let (entered_rx, release_hangup) = phone.modem.pause_next_hangup();
    let person_hangup_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move { service.hangup(&id, person()).await })
    };
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("person hangup should reach modem hangup_call")
        .unwrap();
    drop(release_tts);

    // While person's hang-up is still on the modem, agent_hang_up MUST refuse with call_busy
    // (retryable) instead of returning AlreadyEnded and dropping the transcript from agent_calls.
    let first_agent_res = tokio::time::timeout(Duration::from_secs(5), agent_task)
        .await
        .expect("agent_hang_up should wake promptly once voice stops")
        .unwrap();
    match first_agent_res {
        Err(crate::DaemonError::RelayTransport {
            ref code,
            retryable,
            ..
        }) if code == "call_busy" && retryable => {}
        Err(other) => panic!("expected retryable call_busy during person hangup, got {other:?}"),
        Ok(_) => panic!(
            "agent_hang_up must not return AlreadyEnded and drop agent_calls while person hangup is still on the modem"
        ),
    }
    let lines_before_store = phone.service.lines(&call_id, 0);
    assert!(
        lines_before_store
            .iter()
            .any(|line| line.text.contains(DISCLOSURE_INCOMING)),
        "transcript lines must stay available for publish_calls while hangup finishes: {lines_before_store:?}"
    );

    // Release person's hang-up: final ended record finishes with transcript lines still intact.
    let _ = release_hangup.send(());
    let ended = person_hangup_task
        .await
        .unwrap()
        .expect("person hangup must succeed");
    assert!(matches!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    ));
    assert_eq!(ended.audit.ended_by, Some(person()));
    let lines_at_publish = phone.service.lines(&call_id, 0);
    assert!(
        lines_at_publish
            .iter()
            .any(|line| line.text.contains(DISCLOSURE_INCOMING)),
        "publish_calls must still see full transcript lines after person hangup: {lines_at_publish:?}"
    );

    // Agent retries after the ended record is stored: returns AlreadyEnded so end_agent_call
    // attaches the summary to the stored ended call and drops agent_calls.
    let retry = phone
        .service
        .agent_hang_up(&call_id, None, "Caller left a message.")
        .await
        .expect("retry after end should succeed with AlreadyEnded");
    assert!(
        matches!(retry, AgentHangUp::AlreadyEnded),
        "expected AlreadyEnded on retry after person hangup"
    );
    assert!(phone.service.conversation(&call_id).is_none());
}

#[tokio::test]
async fn row_2259_caller_hangup_during_agent_farewell_keeps_transcript_until_stored() {
    let phone = Phone::new("calls-2259-caller-hangup-during-farewell").await;
    let (call_id, modem_call_id, conversation) = phone
        .agent_answers("+15550194", "Take a message.", None)
        .await;
    phone.until_spoken(DISCLOSURE_INCOMING).await;
    phone.until_quiet(&conversation).await;

    // Hold the agent's farewell in TTS so agent_hang_up waits in finish_speaking.
    let farewell = "Goodbye from the agent.";
    let release_tts = phone.voice.tts.hold(farewell);
    let agent_task = {
        let service = Arc::clone(&phone.service);
        let id = call_id.clone();
        tokio::spawn(async move {
            service
                .agent_hang_up(&id, Some(farewell), "Caller hung up mid-goodbye.")
                .await
        })
    };
    phone.until_spoken(farewell).await;

    // Caller hangs up on the modem and reconcile marks the call RemoteEnded + stops agent voice,
    // before publish_calls stores the ended record and transcript lines.
    phone.modem.remote_hangup("0", &modem_call_id).unwrap();
    let changed = phone.service.reconcile(12 * 60).await.unwrap();
    assert!(
        changed.iter().any(|call| {
            call.call_id == call_id
                && matches!(
                    call.state,
                    CallState::Ended {
                        reason: CallEndReason::RemoteEnded
                    }
                )
        }),
        "reconcile must emit RemoteEnded for caller hangup: {changed:?}"
    );
    drop(release_tts);

    // agent_hang_up waking during the store window MUST fail instead of removing agent_calls
    // before publish_calls reads calls.lines(call_id, 0).
    let first_agent_res = tokio::time::timeout(Duration::from_secs(5), agent_task)
        .await
        .expect("agent_hang_up should wake promptly once caller hangs up")
        .unwrap();
    match first_agent_res {
        Err(crate::DaemonError::RelayTransport { ref code, .. }) if code == "call_not_found" => {}
        Err(other) => panic!("expected call_not_found after caller hangup, got {other:?}"),
        Ok(_) => panic!(
            "agent_hang_up must not return AlreadyEnded and drop agent_calls before publish_calls stores the transcript"
        ),
    }
    let lines_at_publish = phone.service.lines(&call_id, 0);
    assert!(
        lines_at_publish
            .iter()
            .any(|line| line.text.contains(DISCLOSURE_INCOMING)),
        "publish_calls must still see full transcript lines after caller hangup: {lines_at_publish:?}"
    );

    // Once publish_calls has stored the ended call and transcript, the agent's retry attaches the summary.
    let retry = phone
        .service
        .agent_hang_up(&call_id, None, "Caller hung up mid-goodbye.")
        .await
        .expect("retry after caller hangup should return AlreadyEnded");
    assert!(
        matches!(retry, AgentHangUp::AlreadyEnded),
        "expected AlreadyEnded on retry after caller hangup"
    );
    assert!(phone.service.conversation(&call_id).is_none());
}
