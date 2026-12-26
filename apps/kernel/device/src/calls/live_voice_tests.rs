//! Row 1053: an agent call on a live voice model through the real call path (Agent answers on the test modem, the
//! call's scripted streams) against a loopback service that speaks the OpenAI Realtime protocol. The call agent
//! supervises: it hears both sides, steers the voice and answers its questions; a failing voice hands the call to
//! the cascade.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

use super::agent_book::{AgentBinding, AgentHangUp};
use super::agent_call::{AgentConversation, Heard, DISCLOSURE_INCOMING, VOICE_RESUMED};
use super::modem::{MockModemBackend, ModemCallState};
use super::policy::{CallAgentChoice, CallPolicy};
use super::voice_fixture::ScriptedVoiceKit;
use super::{BufferCallAudioSink, CallService};
use crate::config::UserCredentialVaultConfig;
use crate::dictation::streaming::VAD_FRAME_BYTES;
use crate::error::DaemonError;
use crate::local::{
    CallActor, CallHandler, CallState, CallTranscriptSpeaker, CallVoiceMode, CallVoiceStage,
};
use crate::test_temp_dir::TestTempDir;
use crate::voice_capabilities::duplex::OPENAI_REALTIME_SAMPLE_RATE_HZ;
use crate::voice_capabilities::{
    DuplexSessionManager, LiveVoiceMode, LiveVoiceSettings, VaultKeyResolver,
};

const OWNER: &str = "owner-1053";

/// The Vault as the live voice sees it: the providers whose key is saved, or locked.
struct Keys {
    saved: Vec<&'static str>,
    locked: bool,
}

impl VaultKeyResolver for Keys {
    fn resolve_key(
        &self,
        owner_id: &str,
        provider_id: &str,
        _vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<Zeroizing<String>, DaemonError> {
        if self.locked {
            return Err(super::refuse("voice_vault_locked", "locked", false));
        }
        if owner_id == OWNER && self.saved.contains(&provider_id) {
            return Ok(Zeroizing::new("sk-row1053-test".to_owned()));
        }
        Err(super::refuse("voice_no_key", "no key", false))
    }
}

fn call_agent() -> CallAgentChoice {
    CallAgentChoice {
        provider: "claude".into(),
        model: "claude-haiku-5-5".into(),
        account_id: None,
        system_prompt_additions: None,
    }
}

#[test]
fn row1053_the_call_agent_choice_carries_no_voice_settings() {
    let mut wire = json!({
        "provider": "claude",
        "model": "claude-haiku-5-5",
        "account_id": null,
    });
    let parsed: CallAgentChoice = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(parsed, call_agent());
    // The live voice is the person's choice in Settings > Voice, not the call agent's.
    wire["voice_engine"] = json!("duplex");
    assert!(serde_json::from_value::<CallAgentChoice>(wire).is_err());
}

/// What the loopback voice service does after the session starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    /// Answers the caller's first speech with one turn (as the service's own turn detection does: silence is not a
    /// turn), and every `response.create` with a short reply.
    Talks,
    /// Says only what the test tells it and never marks the caller's speech, as Gemini Live once its turn is complete.
    TalksWithoutMarks,
    /// Speaks Gemini Live's own protocol: answers guidance with a short reply and says only what the test tells it.
    Gemini,
    /// Talks like `Talks` until the caller's first speech, then closes the connection.
    DropsOnFirstSpeech,
    /// Transcribes the caller's first speech and closes the connection before sending any reply audio.
    DropsAfterTranscript,
    /// Rejects `session.update` when `turn_detection` is present; behaves like `Talks` when omitted.
    RejectsTurnDetection,
    /// Rejects every `session.update` with `invalid_request_error` (even minimal setup).
    RejectsAnySetting,
    /// Takes the connection and never says a word.
    Silent,
    /// An OpenAI account without API credit: OpenAI's error on the first response, then the connection closes.
    NoCredit,
    /// The same error right after the session setup, before the call asks for anything (D4's second call).
    NoCreditAtSetup,
}

fn no_credit() -> Value {
    json!({"type": "error", "error": {"type": "insufficient_quota", "code": "insufficient_quota",
           "message": "You exceeded your current quota, please check your plan and billing details."}})
}

struct LoopbackVoice {
    service: Service,
    url: String,
    frames: Arc<Mutex<Vec<Value>>>,
    send: mpsc::UnboundedSender<Value>,
    answer: Arc<Mutex<Option<Vec<Value>>>>,
}

impl LoopbackVoice {
    fn answers_next(&self, text: &str, ms: usize) {
        *self.answer.lock().unwrap() = Some(reply_lasting(text, ms));
    }

    async fn start(service: Service) -> Self {
        Self::start_each(&[(service, Duration::ZERO)]).await
    }

    /// Serves one connection after the other, each after its own time to connect.
    async fn start_each(connections: &[(Service, Duration)]) -> Self {
        let service = connections[0].0;
        let connections = connections.to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "ws://{}/v1/realtime?model=gpt-realtime-2.1",
            listener.local_addr().unwrap()
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let (send, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let recorded = Arc::clone(&frames);
        let answer = Arc::new(Mutex::new(None));
        let next_answer = Arc::clone(&answer);
        tokio::spawn(async move {
            for (service, connects_in) in connections {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::time::sleep(connects_in).await;
                let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut write, mut read) = ws.split();
                let mut heard_audio = false;
                let mut opening = None;
                loop {
                    tokio::select! {
                        frame = outgoing.recv() => {
                            let Some(frame) = frame else { break };
                            if frame["type"] == "__drop_connection" {
                                break;
                            }
                            if frame["type"] == "__close_connection" {
                                let code = frame["code"].as_u64().unwrap_or(1000) as u16;
                                let reason = frame["reason"].as_str().unwrap_or("").to_owned();
                                let close = tokio_tungstenite::tungstenite::protocol::CloseFrame {
                                    code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::from(code),
                                    reason: reason.into(),
                                };
                                let _ = write.send(Message::Close(Some(close))).await;
                                break;
                            }
                            if write.send(Message::Text(frame.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        message = read.next() => {
                            let Some(Ok(Message::Text(text))) = message else { break };
                            let frame: Value = serde_json::from_str(&text).unwrap();
                            let kind = frame["type"].as_str().unwrap_or_default().to_owned();
                            let speech = is_speech(&frame);
                            let gemini_turn = frame["clientContent"]["turnComplete"] == true;
                            if let Some(words) = opening_words(&frame) {
                                opening = Some(words);
                            }
                            if kind != "input_audio_buffer.append" {
                                recorded.lock().unwrap().push(frame.clone());
                            }
                            if kind == "session.update"
                                && (service == Service::RejectsAnySetting
                                    || (service == Service::RejectsTurnDetection
                                        && frame["session"]["audio"]["input"]
                                            .get("turn_detection")
                                            .is_some()))
                            {
                                let err = json!({
                                    "type": "error",
                                    "error": {
                                        "type": "invalid_request_error",
                                        "code": "unsupported_value",
                                        "param": "session.audio.input.turn_detection",
                                        "message": "Unsupported value: semantic_vad"
                                    }
                                });
                                let _ = write.send(Message::Text(err.to_string().into())).await;
                                break;
                            }
                            let fails = matches!(
                                (service, kind.as_str()),
                                (Service::NoCredit, "response.create")
                                    | (Service::NoCreditAtSetup, "session.update")
                            );
                            if fails {
                                let _ = write.send(Message::Text(no_credit().to_string().into())).await;
                                break;
                            }
                            let replies = match kind.as_str() {
                                "input_audio_buffer.append"
                                    if !heard_audio
                                        && speech
                                        && service != Service::TalksWithoutMarks =>
                                {
                                    heard_audio = true;
                                    if service == Service::DropsOnFirstSpeech {
                                        break;
                                    }
                                    if service == Service::DropsAfterTranscript {
                                        for event in [
                                            json!({"type": "input_audio_buffer.speech_started"}),
                                            json!({"type": "input_audio_buffer.speech_stopped"}),
                                            json!({"type": "conversation.item.input_audio_transcription.completed",
                                                   "transcript": "What time is my flight?"}),
                                        ] {
                                            let _ = write
                                                .send(Message::Text(event.to_string().into()))
                                                .await;
                                        }
                                        break;
                                    }
                                    let mut turn = vec![
                                        json!({"type": "input_audio_buffer.speech_started"}),
                                        json!({"type": "input_audio_buffer.speech_stopped"}),
                                        json!({"type": "conversation.item.input_audio_transcription.completed",
                                               "transcript": "Actually, make it two."}),
                                    ];
                                    turn.extend(reply("Two it is."));
                                    turn
                                }
                                "response.create" if service != Service::Silent => {
                                    let given = next_answer.lock().unwrap().take();
                                    given.unwrap_or_else(|| reply(opening.as_deref().unwrap_or("Okay.")))
                                }
                                _ if gemini_turn => gemini_reply_lasting("Okay.", 200),
                                _ => Vec::new(),
                            };
                            for reply in replies {
                                if write.send(Message::Text(reply.to_string().into())).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        });
        Self {
            service,
            url,
            frames,
            send,
            answer,
        }
    }

    fn received(&self, kind: &str) -> Vec<Value> {
        self.frames
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame["type"] == kind)
            .cloned()
            .collect()
    }

    async fn until_received(&self, kind: &str, matching: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(frame) = self
                .received(kind)
                .into_iter()
                .find(|frame| matching(frame))
            {
                return frame;
            }
            assert!(
                Instant::now() < deadline,
                "the voice service never got {kind}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// The words a session is to say when it only makes the opening of later calls.
fn opening_words(frame: &Value) -> Option<String> {
    let instructions = frame["session"]["instructions"].as_str()?;
    let (_, words) = instructions.split_once("Say exactly these words")?;
    let (_, words) = words.split_once('"')?;
    Some(words.strip_suffix('"')?.to_owned())
}

/// Whether an appended audio frame carries sound (the line sends silence between the caller's words).
fn is_speech(frame: &Value) -> bool {
    let audio = frame["audio"].as_str().unwrap_or_default();
    base64::engine::general_purpose::STANDARD
        .decode(audio)
        .is_ok_and(|pcm| pcm.iter().any(|byte| *byte != 0))
}

/// One reply of the voice: 200 ms of 24 kHz audio and its transcript.
fn reply(text: &str) -> Vec<Value> {
    reply_lasting(text, 200)
}

fn reply_lasting(text: &str, ms: usize) -> Vec<Value> {
    let audio = reply_audio(ms);
    vec![
        json!({"type": "response.created"}),
        json!({"type": "response.output_audio.delta", "delta": audio}),
        json!({"type": "response.output_audio_transcript.delta", "delta": text}),
        json!({"type": "response.output_audio_transcript.done", "transcript": text}),
        json!({"type": "response.done"}),
    ]
}

/// The same reply as Gemini Live sends it.
fn gemini_reply_lasting(text: &str, ms: usize) -> Vec<Value> {
    let audio = json!({"mimeType": "audio/pcm;rate=24000", "data": reply_audio(ms)});
    [
        json!({"modelTurn": {"parts": [{"inlineData": audio}]}}),
        json!({"outputTranscription": {"text": text}}),
        json!({"generationComplete": true}),
        json!({"turnComplete": true}),
    ]
    .into_iter()
    .map(|content| json!({"serverContent": content}))
    .collect()
}

fn reply_audio(ms: usize) -> String {
    let samples = OPENAI_REALTIME_SAMPLE_RATE_HZ as usize * ms / 1000;
    let mut pcm = Vec::with_capacity(samples * 2);
    for idx in 0..samples {
        // 1 kHz: the call's own format carries it.
        let sample: i16 = if idx % 24 < 12 { 3_000 } else { -3_000 };
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(pcm)
}

struct Phone {
    _dir: TestTempDir,
    service: Arc<CallService>,
    modem: Arc<MockModemBackend>,
    voice: Arc<ScriptedVoiceKit>,
    live_voice: LiveVoiceSettings,
}

impl Phone {
    async fn new(name: &str, keys: Keys, url: &str, live_voice: LiveVoiceSettings) -> Self {
        let dir = TestTempDir::new(name);
        let sessions =
            DuplexSessionManager::with_test_config(Arc::new(keys), Some(url.to_owned()), 2, 4);
        let service = CallService::with_test_live_voice(dir.path().join("calls"), sessions);
        service
            .update_policy(CallPolicy {
                call_agent: Some(call_agent()),
                ..CallPolicy::default()
            })
            .unwrap();
        let (modem, _) = service.test_parts();
        let voice = service.test_voice();
        service.watch_modem().await;
        Self {
            _dir: dir,
            service,
            modem,
            voice,
            live_voice,
        }
    }

    async fn agent_answers(&self) -> Result<(String, String, Arc<AgentConversation>), DaemonError> {
        self.agent_answers_with_context(super::context::CallContext::default())
            .await
    }

    async fn agent_answers_with_context(
        &self,
        context: super::context::CallContext,
    ) -> Result<(String, String, Arc<AgentConversation>), DaemonError> {
        let incoming = self
            .modem
            .simulate_incoming_call("0", "+491701234567")
            .unwrap();
        let ringing = self.service.reconcile(12 * 60).await.unwrap().remove(0);
        let binding = AgentBinding {
            owner_id: OWNER.into(),
            live_voice: self.live_voice.clone(),
            session_id: "phone-room".into(),
            agent_id: "call-agent".into(),
            instruction: "Take the order.".into(),
            opening: None,
            context,
            system_prompt_additions: None,
        };
        let person = CallActor::Person {
            client: "phone".into(),
        };
        let (_, conversation) = self
            .service
            .answer_by_agent(&ringing.call_id, binding, person)
            .await?;
        Ok((ringing.call_id, incoming.id, conversation))
    }

    /// The caller's audio keeps flowing, as on a real line.
    fn caller_audio(&self, frames: usize) {
        self.voice.silence(frames);
    }

    /// The caller says something: speech frames, then silence.
    fn caller_speaks(&self) {
        self.voice
            .caller_says("(heard by the live voice, not the phone)");
    }

    /// Sound on the caller's side without a pause, until the task is aborted.
    fn lasting_sound(&self) -> tokio::task::JoinHandle<()> {
        let kit = Arc::clone(&self.voice);
        tokio::spawn(async move {
            loop {
                // The phone's ear takes 80 ms on end for a voice, no less.
                kit.speech(8);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }
}

async fn heard(conversation: &AgentConversation) -> Heard {
    tokio::time::timeout(Duration::from_secs(10), conversation.speak("", true))
        .await
        .expect("the agent hears something")
        .0
}

fn talking_person() -> CallActor {
    CallActor::Person {
        client: "phone".into(),
    }
}

fn hand_over_binding(phone: &Phone) -> AgentBinding {
    AgentBinding {
        owner_id: OWNER.into(),
        live_voice: phone.live_voice.clone(),
        session_id: "phone-room".into(),
        agent_id: "call-agent".into(),
        instruction: "Agree on a time.".into(),
        opening: None,
        context: super::context::CallContext::default(),
        system_prompt_additions: None,
    }
}

/// Row 1802: an agent whose voice never comes leaves the person on the call. Until then the person can mute and hang
/// up, and afterwards the button works again at once.
#[tokio::test]
async fn row_1802_an_agent_that_cannot_start_leaves_the_person_on_the_call() {
    let voice = LoopbackVoice::start(Service::Silent).await;
    let keys = Keys {
        saved: vec!["openai"],
        locked: false,
    };
    let phone = Phone::new(
        "row1802-silent-voice",
        keys,
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let incoming = phone
        .modem
        .simulate_incoming_call("0", "+491701234567")
        .unwrap();
    let call_id = phone
        .service
        .reconcile(12 * 60)
        .await
        .unwrap()
        .remove(0)
        .call_id;
    phone
        .service
        .answer(&call_id, talking_person())
        .await
        .unwrap();
    phone.service.audio_settled().await;
    let (_, bridge) = phone.service.test_parts();

    let started = Instant::now();
    let handing = tokio::spawn({
        let (service, call_id, binding) = (
            Arc::clone(&phone.service),
            call_id.clone(),
            hand_over_binding(&phone),
        );
        async move {
            service
                .hand_to_agent(&call_id, binding, talking_person())
                .await
                .map(|(call, _)| call)
        }
    });
    voice.until_received("response.create", |_| true).await;

    // Still connecting: the person talks, and the call's other buttons work.
    assert_eq!(
        bridge.audio_use(&incoming.id),
        Some(super::CallAudioUse::Person)
    );
    let muted = phone
        .service
        .set_audio_route(&call_id, true, false)
        .await
        .expect("mute works while the agent connects");
    assert!(muted.audio.muted);
    phone
        .service
        .set_audio_route(&call_id, false, false)
        .await
        .unwrap();

    let refused = handing.await.unwrap().expect_err("the agent never talked");
    assert!(
        matches!(&refused, DaemonError::RelayTransport { code, message, .. }
            if code == "call_agent_not_started"
                && message == "Your agent could not start. You are still on the call."),
        "{refused:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "it ends in time"
    );
    let call = phone.service.open_call(&call_id).unwrap();
    assert_eq!(call.handler, CallHandler::Person);
    assert!(!call.audit.disclosure_played);
    assert_eq!(
        bridge.audio_use(&incoming.id),
        Some(super::CallAudioUse::Person),
        "the microphone was never cut"
    );

    // The next press is a new try, and hanging up ends the call.
    let again = phone
        .service
        .hand_to_agent(&call_id, hand_over_binding(&phone), talking_person())
        .await
        .map(|(call, _)| call);
    assert!(
        !matches!(&again, Err(DaemonError::RelayTransport { code, .. }) if code == "call_busy"),
        "{again:?}"
    );
    phone
        .service
        .hangup(&call_id, talking_person())
        .await
        .unwrap();
    no_voice_stays_open(&phone).await;
}

async fn no_voice_stays_open(phone: &Phone) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while phone.service.live_voice_sessions().active_session_count() > 0 {
        assert!(Instant::now() < deadline, "the late voice is closed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Row 1802: hanging up while the agent connects ends the call, and the voice that comes later is closed.
#[tokio::test]
async fn row_1802_hanging_up_while_the_agent_connects_ends_the_call() {
    for voice_comes_late in [true, false] {
        hang_up_while_the_agent_connects(voice_comes_late).await;
    }
}

async fn hang_up_while_the_agent_connects(voice_comes_late: bool) {
    let voice = LoopbackVoice::start(Service::Silent).await;
    let keys = Keys {
        saved: vec!["openai"],
        locked: false,
    };
    let phone = Phone::new(
        if voice_comes_late {
            "row1802-hang-up"
        } else {
            "row1802-hang-up-silent"
        },
        keys,
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    phone
        .modem
        .simulate_incoming_call("0", "+491701234567")
        .unwrap();
    let call_id = phone
        .service
        .reconcile(12 * 60)
        .await
        .unwrap()
        .remove(0)
        .call_id;
    phone
        .service
        .answer(&call_id, talking_person())
        .await
        .unwrap();
    let handing = tokio::spawn({
        let (service, call_id, binding) = (
            Arc::clone(&phone.service),
            call_id.clone(),
            hand_over_binding(&phone),
        );
        async move {
            service
                .hand_to_agent(&call_id, binding, talking_person())
                .await
                .map(|(call, _)| call)
        }
    });
    voice.until_received("response.create", |_| true).await;
    phone
        .service
        .hangup(&call_id, talking_person())
        .await
        .expect("hanging up works while the agent connects");
    // The voice that comes just after finds no call; one that never comes keeps nobody waiting.
    if voice_comes_late {
        for frame in reply("Too late.") {
            voice.send.send(frame).unwrap();
        }
    }
    let ended = Instant::now();
    let refused = handing.await.unwrap().expect_err("the call has ended");
    assert!(
        matches!(&refused, DaemonError::RelayTransport { code, .. } if code == "call_not_found"),
        "{refused:?}"
    );
    assert!(
        ended.elapsed() < Duration::from_secs(1),
        "well before the limit: {:?}",
        ended.elapsed()
    );
    assert!(phone.service.open_call(&call_id).is_none());
    // The person has their answer; the voice that was on its way is closed behind it.
    no_voice_stays_open(&phone).await;
}

#[tokio::test]
async fn row1053_agent_answers_on_the_live_voice_and_supervises_it() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1053-live-call",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, modem_call, conversation) = phone.agent_answers().await.unwrap();

    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Duplex);
    assert_eq!(
        open.audit.voice_services,
        vec!["OpenAI live voice (drill stand-in)".to_owned()]
    );
    assert!(conversation.is_live());
    let session = voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"].is_string()
        })
        .await;
    let instructions = session["session"]["instructions"].as_str().unwrap();
    assert!(instructions.contains(DISCLOSURE_INCOMING), "{instructions}");
    assert!(
        instructions.contains("likely scam"),
        "the call rules go to the voice"
    );
    assert!(instructions.contains("Take the order."));
    assert!(
        !instructions.contains("+491701234567"),
        "the voice service never gets the caller's number"
    );

    // The voice is asked for its opening line at once: the caller hears the disclosure first.
    let opening = voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    assert!(opening["item"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("opening line"));
    // The opening reply (200 ms) plays out before the caller says anything.
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(
            Instant::now() < deadline,
            "the opening reply never finished playing"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The caller speaks after the voice finished: a reply, not an interruption. The voice answers by itself and the
    // agent hears both sides.
    phone.caller_speaks();
    assert_eq!(
        heard(&conversation).await,
        Heard::Reply("Actually, make it two.".into())
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut voice_lines = Vec::new();
    while !voice_lines.iter().any(|line| line == "Two it is.") {
        assert!(
            Instant::now() < deadline,
            "the agent never got the voice's words: {voice_lines:?}"
        );
        voice_lines.extend(conversation.take_voice_lines());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        voice_lines,
        vec!["Okay.".to_owned(), "Two it is.".to_owned()],
        "the opening reply, then the answer, one line each"
    );
    let lines = phone.service.lines(&call_id, 0);
    assert!(lines
        .iter()
        .any(|line| line.speaker == CallTranscriptSpeaker::Caller
            && line.text == "Actually, make it two."));
    assert!(
        lines
            .iter()
            .any(|line| line.speaker == CallTranscriptSpeaker::Agent && line.text == "Two it is."),
        "one transcript line per reply, not per word: {lines:?}"
    );

    // The agent steers: the voice gets it as guidance and speaks next.
    assert_eq!(
        conversation
            .speak("Confirm the total before ending.", false)
            .await,
        (
            Heard::Queued,
            "Confirm the total before ending.".chars().count()
        )
    );
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
                && frame["item"]["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Confirm the total before ending."))
        })
        .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while voice.received("response.create").len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the guidance asks the voice to speak"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The voice asks the agent; the agent's next words are its answer.
    voice
        .send
        .send(json!({
            "type": "response.function_call_arguments.done",
            "call_id": "ask-1",
            "name": "ask_chariox_agent",
            "arguments": json!({"prompt": "Which day can they deliver?"}).to_string(),
        }))
        .unwrap();
    // The question is already waiting when the agent starts listening: listening must not drop it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = loop {
        match heard(&conversation).await {
            Heard::Question(question) => break question,
            Heard::Silence | Heard::Reply(_) => continue,
            other => panic!("expected the voice's question, got {other:?}"),
        }
    };
    assert_eq!(asked, "Which day can they deliver?");
    conversation.speak("Friday morning.", false).await;
    let answer = voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["type"] == "function_call_output"
        })
        .await;
    assert_eq!(answer["item"]["call_id"], "ask-1");
    assert!(answer["item"]["output"]
        .as_str()
        .unwrap()
        .contains("Friday morning."));

    // Every reply is timed from the end of the caller's speech to the line.
    let timing = conversation
        .voice_timing()
        .expect("the live voice timed its replies");
    let total = timing.stages.last().unwrap();
    assert_eq!(
        (total.from, total.to),
        (CallVoiceStage::SpeechEnd, CallVoiceStage::FirstAudioOut)
    );
    assert!(total.count >= 1, "{timing:?}");
    assert_eq!(
        timing.interrupted, 0,
        "the caller spoke after the replies: {timing:?}"
    );

    let AgentHangUp::Ended(ended) = phone
        .service
        .agent_hang_up(
            &call_id,
            Some("Thank you, goodbye."),
            "Two, delivered Friday.",
        )
        .await
        .unwrap()
    else {
        panic!("the agent ended the call");
    };
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Thank you, goodbye."))
        })
        .await;
    assert_eq!(ended.audit.voice_mode, CallVoiceMode::Duplex);
    assert!(matches!(ended.state, CallState::Ended { .. }));
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(
        phone.voice.spoken().is_empty(),
        "nothing went through the phone's own speech synthesis: {:?}",
        phone.voice.spoken()
    );
}

#[tokio::test]
async fn row1053_guidance_never_cuts_the_voice_off_and_joins_its_next_answer() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1053-live-guidance",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (_call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    for frame in reply_lasting("Here is everything on today's menu.", 2_000) {
        voice.send.send(frame).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 9_600 || !conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "the reply never started playing");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let guided = |frame: &Value| {
        frame["item"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Mention the lunch special."))
    };

    // The agent steers while the voice is talking: nothing reaches the voice yet, its reply plays on.
    conversation
        .speak("Mention the lunch special.", false)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!voice
        .received("conversation.item.create")
        .iter()
        .any(guided));
    assert!(
        voice.received("response.cancel").is_empty(),
        "the voice was not cut off"
    );
    assert_eq!(
        voice.received("response.create").len(),
        1,
        "only the opening was asked for"
    );

    // The caller takes the turn: the guidance goes into the voice's answer to it, with no reply of its own.
    phone.caller_speaks();
    voice
        .until_received("conversation.item.create", |frame| guided(frame))
        .await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(
        voice.received("response.create").len(),
        1,
        "the caller's turn gets one answer, the voice's own"
    );
}

#[tokio::test]
async fn row1053_the_agents_farewell_is_said_even_when_it_hangs_up_while_the_caller_talks() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1053-live-farewell",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "the opening never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The caller talks for a second, paced like a real line; the agent hangs up in the middle of it.
    let line = Arc::clone(&phone.voice);
    let talking = tokio::spawn(async move {
        for _ in 0..50 {
            line.speech(1);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        line.silence(30);
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let AgentHangUp::Ended(_) = phone
        .service
        .agent_hang_up(&call_id, Some("Goodbye for now."), "Ended mid-sentence.")
        .await
        .unwrap()
    else {
        panic!("the agent ended the call");
    };
    talking.await.unwrap();
    let frames = voice.frames.lock().unwrap().clone();
    let farewell = frames
        .iter()
        .position(|frame| {
            frame["item"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Goodbye for now."))
        })
        .expect("the farewell reached the voice");
    assert!(
        frames[farewell..]
            .iter()
            .any(|frame| frame["type"] == "response.create"),
        "the voice is asked to say the farewell, not to fold it into the caller's turn"
    );
}

#[tokio::test]
async fn row1053_the_farewell_waits_for_the_service_to_end_the_callers_turn() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1053-live-farewell-turn",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "the opening never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The service hears the caller start; its turn stays open while the line is quiet on the phone's side.
    voice
        .send
        .send(json!({"type": "input_audio_buffer.speech_started"}))
        .unwrap();
    let service = Arc::clone(&phone.service);
    let hang_up = tokio::spawn(async move {
        service
            .agent_hang_up(&call_id, Some("Goodbye for now."), "Ended.")
            .await
    });
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        voice.received("response.create").len(),
        1,
        "no farewell while the service still has the caller's turn open"
    );
    voice
        .send
        .send(json!({"type": "input_audio_buffer.speech_stopped"}))
        .unwrap();
    for frame in reply("Sure.") {
        voice.send.send(frame).unwrap();
    }
    let AgentHangUp::Ended(_) = hang_up.await.unwrap().unwrap() else {
        panic!("the agent ended the call");
    };
    assert_eq!(
        voice.received("response.create").len(),
        2,
        "the farewell is said after the service's answer"
    );
}

#[tokio::test]
async fn row1053_a_caller_talking_over_the_live_voice_interrupts_it() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1053-live-barge-in",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    // Row 1845: a live voice is heard on the person's phone as well.
    let ear = Arc::new(BufferCallAudioSink::new());
    *phone.voice.person.lock().unwrap() = Some(ear.clone());
    let (_call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    // A two-second reply is still playing when the caller starts talking.
    for frame in reply_lasting("Let me read you the whole menu.", 2_000) {
        voice.send.send(frame).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 9_600 || !conversation.is_agent_speaking() {
        assert!(
            Instant::now() < deadline,
            "the long reply never started playing"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for frame in [
        json!({"type": "input_audio_buffer.speech_started"}),
        json!({"type": "input_audio_buffer.speech_stopped"}),
        json!({"type": "conversation.item.input_audio_transcription.completed",
               "transcript": "Wait, just the pizzas."}),
    ] {
        voice.send.send(frame).unwrap();
    }
    assert_eq!(
        heard(&conversation).await,
        Heard::Interrupted("Wait, just the pizzas.".into())
    );
    let played = phone.voice.sink.pcm_bytes().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        phone.voice.sink.pcm_bytes().len(),
        played,
        "the rest of the reply never reaches the line"
    );
    assert_eq!(ear.pcm_bytes(), phone.voice.sink.pcm_bytes());
    assert_eq!(ear.stop_count(), phone.voice.sink.stop_count());
    assert!(ear.stop_count() > 0, "the interruption stops both outputs");
}

#[tokio::test]
async fn row1053_a_live_voice_that_fails_mid_call_hands_the_call_to_the_cascade() {
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::RejectsAnySetting, Duration::ZERO),
        (Service::RejectsAnySetting, Duration::ZERO),
    ])
    .await;
    let phone = Phone::new(
        "row1053-live-drop",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, modem_call, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    // The caller heard the voice's opening line before it failed.
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The caller starts talking; the service drops the connection on it.
    phone.voice.speech(3);
    let told = heard(&conversation).await;
    let Heard::VoiceChanged(_) = told else {
        panic!("the agent is told the live voice stopped, got {told:?}");
    };
    assert!(!conversation.is_live());
    assert!(
        conversation.live_voice_stopped(),
        "the person reads that it stopped, not that it could not start"
    );
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(
        open.audit.voice_mode,
        CallVoiceMode::Cascade,
        "the record names the voice that talks now"
    );
    assert!(
        open.audit
            .voice_fallback
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Live voice stopped:")),
        "the record says the live voice stopped: {:?}",
        open.audit.voice_fallback
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !phone.voice.spoken().join(" ").contains(VOICE_RESUMED) {
        assert!(
            Instant::now() < deadline,
            "the cascade never picked up the call: {:?}",
            phone.voice.spoken()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Active,
        "the caller is not hung up on"
    );
    while conversation.is_agent_speaking() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    phone.voice.caller_says("Hello, are you still there?");
    assert_eq!(
        heard(&conversation).await,
        Heard::Reply("Hello, are you still there?".into())
    );
    assert!(phone.service.open_call(&call_id).is_some());
}

#[tokio::test]
async fn row1053_a_live_voice_that_cannot_connect_answers_on_the_cascade_with_the_reason() {
    // Nothing listens on this port: the live voice cannot connect.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/realtime", closed.local_addr().unwrap());
    drop(closed);
    let phone = Phone::new(
        "row1053-live-unreachable",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade);
    assert!(open.audit.voice_fallback.is_some());
    assert!(!conversation.is_live());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !phone
        .voice
        .spoken()
        .iter()
        .any(|said| said.starts_with(DISCLOSURE_INCOMING))
    {
        assert!(Instant::now() < deadline, "the cascade says the disclosure");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn row1053_live_voice_off_answers_on_the_cascade_even_with_a_key() {
    let phone = Phone::new(
        "row1053-live-off",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        "ws://127.0.0.1:9/v1/realtime",
        LiveVoiceSettings {
            mode: LiveVoiceMode::Off,
            ..LiveVoiceSettings::default()
        },
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade);
    assert_eq!(
        open.audit.voice_fallback, None,
        "the person chose it: no reason to show"
    );
    assert!(!conversation.is_live());
}

#[tokio::test]
async fn row1053_a_locked_vault_answers_on_the_cascade_in_auto() {
    let phone = Phone::new(
        "row1053-live-locked",
        Keys {
            saved: vec!["openai"],
            locked: true,
        },
        "ws://127.0.0.1:9/v1/realtime",
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade);
    assert!(open
        .audit
        .voice_fallback
        .as_deref()
        .is_some_and(|reason| reason.contains("Unlock")));
    assert!(!conversation.is_live());
}

async fn until_line(phone: &Phone, call_id: &str, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !phone
        .service
        .lines(call_id, 0)
        .iter()
        .any(|line| line.text.contains(text))
    {
        assert!(
            Instant::now() < deadline,
            "the transcript never had {text:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Row 1053 D4: Miguel's OpenAI account had no API credit. The live voice failed 63-83 ms after the phone answered,
/// the cascade carried on with "the line dropped" instead of the disclosure, and the record still said live voice
/// with no fallback; the second call's reason was only "no active duplex voice session". Now the live voice starts
/// its opening while the phone rings: the call is answered on the cascade, which says the disclosure, and the
/// record, the transcript and the agent's brief all say why.
#[tokio::test]
async fn row1053_a_live_voice_without_credit_answers_on_the_cascade_and_says_why() {
    for (service, name) in [
        (Service::NoCredit, "row1053-no-credit"),
        (Service::NoCreditAtSetup, "row1053-no-credit-setup"),
    ] {
        let voice = LoopbackVoice::start(service).await;
        let phone = Phone::new(
            name,
            Keys {
                saved: vec!["openai"],
                locked: false,
            },
            &voice.url,
            LiveVoiceSettings::default(),
        )
        .await;
        let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
        let open = phone.service.open_call(&call_id).unwrap();
        assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade, "{name}");
        let reason = open.audit.voice_fallback.clone().unwrap_or_default();
        assert!(
            reason
                .starts_with("Live voice was unavailable: Your OpenAI account has no API credit."),
            "{name}: {reason:?}"
        );
        assert!(
            !conversation.is_live(),
            "{name}: the agent is briefed for the phone's voice"
        );
        until_line(&phone, &call_id, "Live voice was unavailable").await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while phone.voice.spoken().is_empty() {
            assert!(
                Instant::now() < deadline,
                "{name}: the cascade never talked"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            phone.voice.spoken()[0].starts_with(DISCLOSURE_INCOMING),
            "{name}: the caller hears the disclosure first, not an apology: {:?}",
            phone.voice.spoken()
        );
        while conversation.is_agent_speaking() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        phone.voice.caller_says("Hi, is this the office?");
        assert_eq!(
            heard(&conversation).await,
            Heard::Reply("Hi, is this the office?".into()),
            "{name}: the agent was never on the live voice, so it is not told it stopped"
        );
    }
}

#[tokio::test]
async fn row1335_live_voice_logs_calls_audio_summary_with_pacing_and_resampling() {
    let logs = crate::logging::capture::start();
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1335-live-audio",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 3_200 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "opening reply never played");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    phone.caller_speaks();
    assert_eq!(
        heard(&conversation).await,
        Heard::Reply("Actually, make it two.".into())
    );
    let _ = phone
        .service
        .agent_hang_up(&call_id, None, "Done.")
        .await
        .unwrap();
    let close_deadline = Instant::now() + Duration::from_secs(10);
    let audio_log = loop {
        if let Some(record) = logs
            .records()
            .into_iter()
            .find(|record| record.starts_with("calls.audio ") && record.contains(&call_id))
        {
            break record;
        }
        assert!(
            Instant::now() < close_deadline,
            "calls.audio summary was never logged for live call {call_id}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(audio_log.contains("\"mode\":\"live\""), "{audio_log}");
    assert!(
        !audio_log.contains("\"frames_written\":0"),
        "expected frames written > 0: {audio_log}"
    );
    assert!(audio_log.contains("\"pacer_underruns\":"), "{audio_log}");
    assert!(audio_log.contains("\"sink_underruns\":0"), "{audio_log}");
    assert!(audio_log.contains("\"late_ticks\":"), "{audio_log}");
    assert!(audio_log.contains("\"max_tick_lag_ms\":"), "{audio_log}");
    assert!(
        audio_log.contains("\"uplink_dropped_frames\":0"),
        "{audio_log}"
    );
}

/// Row 1371: the live voice rules must explicitly allow taking messages and appointment requests
/// without agreeing to anything or revealing schedule/private details.
#[test]
fn row_1371_live_voice_instructions_allow_taking_appointment_requests_without_agreeing() {
    let context = super::context::CallContext::default();
    let brief = super::live_voice::LiveVoiceBrief {
        greeting: DISCLOSURE_INCOMING,
        greeting_said: false,
        incoming: true,
        instruction: "Screen the call.",
        context: &context,
        system_prompt_additions: None,
    };
    let instructions = super::live_voice::live_voice_instructions(&brief);
    assert!(
        instructions.to_ascii_lowercase().contains("appointment")
            && instructions.to_ascii_lowercase().contains("take messages"),
        "live voice must be told to take messages and appointment requests without agreeing: {instructions}"
    );
    assert!(
        !instructions.contains("Additional instructions from the person"),
        "no additions section when unset: {instructions}"
    );

    let with_additions = super::live_voice::LiveVoiceBrief {
        system_prompt_additions: Some("Speak Finnish if the caller starts in Finnish."),
        ..brief
    };
    let composed = super::live_voice::live_voice_instructions(&with_additions);
    let rules_pos = composed
        .find(super::agent_call::LIVE_VOICE_CALL_RULES)
        .unwrap();
    let extra_pos = composed
        .find("Speak Finnish if the caller starts in Finnish.")
        .unwrap();
    assert!(
        rules_pos < extra_pos,
        "Chariox rules must come before person additions in live voice instructions: {composed}"
    );
}

/// Row 1371: calling or answering the owner's own number greets the owner by name directly
/// (never treating them as a stranger / 'the owner'), supports message-taking if someone else
/// speaks, and never sends raw phone numbers to the live voice service.
#[tokio::test]
async fn row_1371_owner_self_live_call_greets_owner_by_name_and_never_leaks_number() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1371-owner-self",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let context = super::context::CallContext {
        owner_name: Some("Miguel".into()),
        owner_numbers: vec!["+358401112222".into()],
        party: super::context::CallParty::Owner,
    };
    let (call_id, _, _) = phone.agent_answers_with_context(context).await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.contact_name.as_deref(), Some("Miguel"));

    let session = voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"].is_string()
        })
        .await;
    let instructions = session["session"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("Hello Miguel, this is your automated assistant."),
        "{instructions}"
    );
    assert!(
        instructions.contains("Miguel called in on their own number and you answered."),
        "{instructions}"
    );
    assert!(
        !instructions.contains("Someone called Miguel"),
        "owner-self call must not frame owner as a third-party caller: {instructions}"
    );
    assert!(
        instructions.contains("Address Miguel directly by name"),
        "{instructions}"
    );
    assert!(
        instructions.contains("take the message smoothly without refusing"),
        "{instructions}"
    );
    assert!(
        !instructions.contains("358401112222") && !instructions.contains("+491701234567"),
        "live voice service must never receive raw phone numbers: {instructions}"
    );
}

/// Row 1371: a known contact call names both owner and contact in the live voice brief,
/// explicitly allows taking appointment requests without agreeing, preserves scam guards,
/// and never leaks phone numbers.
#[tokio::test]
async fn row_1371_known_contact_live_call_names_contact_and_allows_appointment_requests() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1371-known-contact",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let context = super::context::CallContext {
        owner_name: Some("Miguel".into()),
        owner_numbers: vec!["+358401112222".into()],
        party: super::context::CallParty::Contact {
            name: "Dr. Weber".into(),
            organization: Some("Dental Clinic".into()),
            phone_label: Some("work".into()),
        },
    };
    let (call_id, _, _) = phone.agent_answers_with_context(context).await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.contact_name.as_deref(), Some("Dr. Weber"));

    let session = voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"].is_string()
        })
        .await;
    let instructions = session["session"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("Hello, this is Miguel's automated assistant."),
        "{instructions}"
    );
    assert!(
        instructions.contains("Dr. Weber (Dental Clinic)"),
        "{instructions}"
    );
    assert!(
        instructions.contains("appointment")
            && instructions.contains("without confirming or agreeing")
            && instructions.contains("likely scam"),
        "{instructions}"
    );
    assert!(
        !instructions.contains("358401112222") && !instructions.contains("+491701234567"),
        "live voice service must never receive raw phone numbers: {instructions}"
    );
}

/// Row 1334: when the first `PlayAudio` delta of a reply arrives, `run_live_voice` must flush
/// immediately due frames to the sink instead of waiting up to 20 ms for the next pacer tick.
#[tokio::test]
async fn row_1334_first_live_audio_delta_flushes_immediately_without_waiting_for_pacer_tick() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1334-immediate-first-audio",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    // Wait for opening line playback (200 ms = 6400 B at 16 kHz) and its closing tick to finish.
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "opening reply never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Stagger 5 reply turns across non-multiples of the 20 ms tick interval so a tick-aligned
    // loop reliably waits 10..19 ms while an immediate flush writes within a few milliseconds.
    for (idx, stagger_ms) in [7_u64, 13, 17, 11, 15].into_iter().enumerate() {
        tokio::time::sleep(Duration::from_millis(stagger_ms)).await;
        let before_bytes = phone.voice.sink.pcm_bytes().len();
        for frame in [
            json!({"type": "input_audio_buffer.speech_started"}),
            json!({"type": "input_audio_buffer.speech_stopped"}),
            json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": format!("Turn {idx} question.")
            }),
        ] {
            voice.send.send(frame).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(stagger_ms)).await;
        for frame in reply(&format!("Turn {idx} answer.")) {
            voice.send.send(frame).unwrap();
        }
        let turn_deadline = Instant::now() + Duration::from_secs(5);
        while phone.voice.sink.pcm_bytes().len() < before_bytes + 6_400
            || conversation.is_agent_speaking()
        {
            assert!(Instant::now() < turn_deadline, "turn {idx} never finished");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    let timing = conversation
        .voice_timing()
        .expect("live voice recorded per-turn timing");
    assert_eq!(
        timing.interrupted, 0,
        "clean staggered turns must not record false interruptions: {timing:?}"
    );
    let synth_to_out = timing
        .stages
        .iter()
        .find(|stage| {
            stage.from == CallVoiceStage::SynthFirstAudio
                && stage.to == CallVoiceStage::FirstAudioOut
        })
        .expect("SynthFirstAudio -> FirstAudioOut stage recorded");
    assert!(
        synth_to_out.count >= 5,
        "expected >= 5 timed replies: {timing:?}"
    );
    assert!(
        synth_to_out.p95_ms.unwrap_or(u64::MAX) <= 5,
        "first audio delta must flush immediately without waiting for the 20 ms tick: {synth_to_out:?}"
    );
    assert_eq!(
        phone.voice.sink.stop_count(),
        0,
        "idle speech_started between clean turns must not kill and cold-respawn the playback sink"
    );

    let _ = phone.service.agent_hang_up(&call_id, None, "Done.").await;
}

#[tokio::test]
async fn plain_word_live_voice_fallback_notices_hide_internal_transport_jargon() {
    // 1. Live voice cannot connect at call start -> plain words with zero internal jargon.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/realtime", closed.local_addr().unwrap());
    drop(closed);
    let phone = Phone::new(
        "plain-word-live-unreachable",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, _) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    let fallback = open.audit.voice_fallback.as_deref().unwrap_or_default();
    assert_eq!(
        fallback,
        "Live voice was unavailable: Could not connect to live voice. Check your connection and API key. The phone's voice was used."
    );
    let lines = phone.service.lines(&call_id, 0);
    let note = lines
        .iter()
        .find(|line| line.speaker == CallTranscriptSpeaker::Note)
        .expect("transcript fallback note");
    assert_eq!(
        note.text,
        "Live voice was unavailable: Could not connect to live voice. Check your connection and API key. The phone's voice was used."
    );
    for forbidden in [
        "kernel",
        "duplex speech",
        "voice_duplex",
        "ws://",
        "127.0.0.1",
    ] {
        assert!(
            !fallback.to_ascii_lowercase().contains(forbidden),
            "fallback leaked {forbidden:?}: {fallback:?}"
        );
    }

    // 2. Live voice drops mid-call -> plain words with zero internal jargon.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::RejectsAnySetting, Duration::ZERO),
        (Service::RejectsAnySetting, Duration::ZERO),
    ])
    .await;
    let phone2 = Phone::new(
        "plain-word-live-drop",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id2, _, conversation2) = phone2.agent_answers().await.unwrap();
    phone2.caller_audio(5);
    until_line(&phone2, &call_id2, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    phone2.voice.speech(3);
    let told = heard(&conversation2).await;
    assert!(matches!(told, Heard::VoiceChanged(_)), "got {told:?}");
    let open2 = phone2.service.open_call(&call_id2).unwrap();
    let fallback2 = open2.audit.voice_fallback.as_deref().unwrap_or_default();
    // Row 1364: the drop's own plain reason is kept.
    assert!(
        fallback2.starts_with("Live voice stopped:"),
        "unexpected mid-call fallback: {fallback2:?}"
    );
    for forbidden in [
        "kernel",
        "duplex speech",
        "voice_duplex",
        "ws://",
        "127.0.0.1",
    ] {
        assert!(
            !fallback2.to_ascii_lowercase().contains(forbidden),
            "mid-call fallback leaked {forbidden:?}: {fallback2:?}"
        );
    }
}

#[test]
fn row1364_fallback_notes_preserve_plain_connection_reasons_and_hide_internal_jargon() {
    assert_eq!(
        super::live_voice::fallback_on_start_note(
            "Could not connect to live voice. Check your connection and API key."
        ),
        "Live voice was unavailable: Could not connect to live voice. Check your connection and API key. The phone's voice was used."
    );
    assert_eq!(
        super::live_voice::fallback_on_start_note("Could not prepare the live voice connection."),
        "Live voice was unavailable: Could not prepare the live voice connection. The phone's voice was used."
    );
    assert_eq!(
        super::live_voice::fallback_mid_call_note("OpenAI ended the live voice: session expired"),
        "Live voice stopped: OpenAI ended the live voice: session expired. The phone's voice took over."
    );
    for raw in [
        "",
        "ws://127.0.0.1:9999/v1/realtime failed: Connection refused (os error 111)",
        "kernel duplex speech error: voice_duplex_closed",
        "unexpected tungstenite frame",
    ] {
        assert_eq!(
            super::live_voice::fallback_on_start_note(raw),
            "Live voice was unavailable, so the phone's voice was used.",
            "raw start reason must collapse: {raw:?}"
        );
        assert_eq!(
            super::live_voice::fallback_mid_call_note(raw),
            "Live voice stopped, so the phone's voice took over.",
            "raw mid-call reason must collapse: {raw:?}"
        );
    }
}

#[test]
fn live_voice_instructions_strips_agent_preamble_phone_numbers_and_forbids_spoken_summary() {
    let context = super::context::CallContext {
        owner_name: Some("Miguel".into()),
        owner_numbers: vec!["+15550100".into()],
        party: super::context::CallParty::Unknown,
    };
    let raw_instruction =
        "Agent agent-795369cf1a41f30bb546c64d8a7e90e9 asks you to call +15550199: \
         Listen carefully to Alex's message, answer briefly, and summarize. \
         Ask for Alex's full name, topic and callback number. \
         If agent-2 follows up, call +15550188. Then summarize the call.";
    let brief = super::live_voice::LiveVoiceBrief {
        greeting: super::agent_call::DISCLOSURE_OUTGOING,
        greeting_said: false,
        incoming: false,
        instruction: raw_instruction,
        context: &context,
        system_prompt_additions: None,
    };
    let instructions = super::live_voice::live_voice_instructions(&brief);
    let lower = instructions.to_ascii_lowercase();

    assert!(
        !lower.contains("agent-795369") && !lower.contains("agent-2"),
        "live voice instructions must never leak internal agent IDs: {instructions}"
    );
    assert!(
        !instructions.contains("+15550199")
            && !instructions.contains("15550199")
            && !instructions.contains("+15550188"),
        "live voice instructions must never leak raw phone numbers: {instructions}"
    );
    assert!(
        !lower.contains("asks you to call"),
        "live voice instructions must strip request_call routing preamble: {instructions}"
    );
    assert!(
        !lower.contains("then summarize") && !lower.contains("write 'likely scam' in the summary"),
        "live voice instructions must never ask the speech model to produce a summary: {instructions}"
    );
    assert!(
        instructions.contains("Listen carefully to Alex's message, answer briefly."),
        "real call goal must stay intact: {instructions}"
    );
    assert!(
        instructions.contains("spoken directly aloud to the caller")
            && instructions.contains("Never say or append \"Summary:\""),
        "live voice instructions must explicitly forbid speaking summaries aloud: {instructions}"
    );
    assert_eq!(
        super::live_voice::sanitize_live_voice_instruction(
            "The person asks you to call +15550177: Ask when they open. Then summarize what they said."
        ),
        "Ask when they open."
    );
    assert_eq!(
        super::live_voice::sanitize_live_voice_instruction(
            "Ask whether the price is $19.99 and email sales@example.com or check https://example.com/status.html."
        ),
        "Ask whether the price is $19.99 and email sales@example.com or check https://example.com/status.html."
    );
    assert_eq!(
        super::live_voice::sanitize_live_voice_instruction(
            "Confirm $19.99 with sales@example.com. Then summarize the call."
        ),
        "Confirm $19.99 with sales@example.com."
    );
}

#[test]
fn strip_spoken_summary_tail_removes_labeled_summary_without_touching_normal_speech() {
    use super::agent_call::strip_spoken_summary_tail;

    assert_eq!(
        strip_spoken_summary_tail(
            "I'll pass that along. Summary: Alex asked if tomorrow at 10 works."
        ),
        "I'll pass that along."
    );
    assert_eq!(
        strip_spoken_summary_tail("I'll pass that along.\nSUMMARY: Caller wants a callback."),
        "I'll pass that along."
    );
    assert_eq!(strip_spoken_summary_tail("Summary: Alex called."), "");
    assert_eq!(
        strip_spoken_summary_tail("Could you give me a quick summary of what you need?"),
        "Could you give me a quick summary of what you need?"
    );
}

#[tokio::test]
async fn live_voice_session_update_never_sends_agent_preamble_or_phone_number() {
    use super::modem::ModemBackend as _;

    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "no-spoken-summary-loopback",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let binding = AgentBinding {
        system_prompt_additions: None,
        owner_id: OWNER.into(),
        live_voice: phone.live_voice.clone(),
        session_id: "phone-room".into(),
        agent_id: "call-agent".into(),
        instruction: "Agent agent-795369cf1a41f30bb546c64d8a7e90e9 asks you to call +15550199: \
             Take Alex's message. Then summarize the call."
            .into(),
        opening: None,
        context: super::context::CallContext {
            owner_name: Some("Miguel".into()),
            owner_numbers: vec!["+15550100".into()],
            party: super::context::CallParty::Unknown,
        },
    };
    let person = CallActor::Person {
        client: "phone".into(),
    };
    let super::book::PlaceOutcome::Placed(_) = phone
        .service
        .place_for_agent("+15550199", binding, person)
        .await
        .unwrap()
    else {
        panic!("expected Placed outcome");
    };
    let dialled = phone.modem.list_calls("0").await.unwrap().remove(0);
    phone.modem.remote_answer("0", &dialled.id).unwrap();
    phone.service.reconcile(600).await.unwrap();

    let session = voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"].is_string()
        })
        .await;
    let instructions = session["session"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("Hello, this is an automated assistant calling on behalf of Miguel."),
        "outgoing disclosure must introduce itself on behalf of the owner: {instructions}"
    );
    assert!(
        !instructions.contains("the person I work for"),
        "outgoing disclosure with known owner name must not say 'the person I work for': {instructions}"
    );
    assert!(!instructions.contains("agent-795369"), "{instructions}");
    assert!(!instructions.contains("15550199"), "{instructions}");
    assert!(!instructions.contains("asks you to call"), "{instructions}");
    assert!(!instructions.contains("Then summarize"), "{instructions}");
    assert!(
        instructions.contains("Take Alex's message."),
        "{instructions}"
    );
}

#[test]
fn live_voice_instructions_introduces_owner_by_name_and_falls_back_when_unset_or_unsafe() {
    let named_context = super::context::CallContext {
        owner_name: Some("Miguel".into()),
        owner_numbers: vec!["+15550100".into()],
        party: super::context::CallParty::Unknown,
    };
    let named_brief = super::live_voice::LiveVoiceBrief {
        greeting: super::agent_call::DISCLOSURE_OUTGOING,
        greeting_said: false,
        incoming: false,
        instruction: "Take Alex's message.",
        context: &named_context,
        system_prompt_additions: None,
    };
    let named = super::live_voice::live_voice_instructions(&named_brief);
    assert!(
        named.contains("Hello, this is an automated assistant calling on behalf of Miguel."),
        "{named}"
    );
    assert!(!named.contains("the person I work for"), "{named}");
    assert!(
        !named.contains("15550100") && !named.contains("agent-"),
        "{named}"
    );

    for unsafe_owner in [
        None,
        Some("   "),
        Some("miguel@example.com"),
        Some("550e8400-e29b-41d4-a716-446655440000"),
        Some("+15550199"),
        Some("agent-795369cf"),
    ] {
        let ctx = super::context::CallContext {
            owner_name: unsafe_owner.map(str::to_owned),
            ..Default::default()
        };
        let brief = super::live_voice::LiveVoiceBrief {
            greeting: super::agent_call::DISCLOSURE_OUTGOING,
            greeting_said: false,
            incoming: false,
            instruction: "Take a message.",
            context: &ctx,
            system_prompt_additions: None,
        };
        let instructions = super::live_voice::live_voice_instructions(&brief);
        assert!(
            instructions.contains("calling for the person I work for"),
            "unset/unsafe owner ({unsafe_owner:?}) must fall back cleanly: {instructions}"
        );
        assert!(
            !instructions.contains("miguel@example.com")
                && !instructions.contains("550e8400")
                && !instructions.contains("15550199")
                && !instructions.contains("agent-795369cf"),
            "unsafe owner ({unsafe_owner:?}) must never leak into instructions: {instructions}"
        );
    }
}

#[tokio::test]
async fn live_voice_retries_transient_connect_drop_and_succeeds() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://{}/v1/realtime?model=gpt-realtime-2.1",
        listener.local_addr().unwrap()
    );
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let n = attempts_srv.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                // Drop the first TCP connection immediately to simulate a transient network error.
                drop(stream);
                continue;
            }
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            let (mut write, mut read) = ws.split();
            while let Some(Ok(Message::Text(text))) = read.next().await {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["type"].as_str() == Some("response.create") {
                    for msg in reply("Connected after retry.") {
                        if write
                            .send(Message::Text(msg.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            break;
        }
    });

    let phone = Phone::new(
        "calls-p0-live-retry-transient",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Duplex);
    assert!(conversation.is_live());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "transient connect drop must retry once and succeed on attempt 2"
    );
}

#[tokio::test]
async fn live_voice_does_not_retry_no_credit_account_refusal() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://{}/v1/realtime?model=gpt-realtime-2.1",
        listener.local_addr().unwrap()
    );
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_srv = Arc::clone(&attempts);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            attempts_srv.fetch_add(1, Ordering::SeqCst);
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            let (mut write, mut read) = ws.split();
            while let Some(Ok(Message::Text(text))) = read.next().await {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["type"].as_str() == Some("session.update") {
                    let _ = write
                        .send(Message::Text(no_credit().to_string().into()))
                        .await;
                    break;
                }
            }
        }
    });

    let phone = Phone::new(
        "calls-p0-live-no-retry-credit",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Cascade);
    assert!(!conversation.is_live());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "account no-credit refusal must fall back immediately without retrying"
    );
}

#[tokio::test]
async fn take_over_during_live_voice_startup_closes_started_duplex_session() {
    use super::modem::ModemBackend as _;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://{}/v1/realtime?model=gpt-realtime-2.1",
        listener.local_addr().unwrap()
    );
    let (opening_tx, opening_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut write, mut read) = ws.split();
        let mut opening_tx = Some(opening_tx);
        let mut release_rx = Some(release_rx);
        while let Some(Ok(Message::Text(text))) = read.next().await {
            let frame: Value = serde_json::from_str(&text).unwrap();
            if frame["type"] == "response.create" {
                if let Some(tx) = opening_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = release_rx.take() {
                    let _ = rx.await;
                }
                for item in reply("Okay.") {
                    if write
                        .send(Message::Text(item.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    });

    let phone = Phone::new(
        "calls-takeover-live-startup-close",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &url,
        LiveVoiceSettings::default(),
    )
    .await;
    let person = || CallActor::Person {
        client: "phone".into(),
    };
    let binding = AgentBinding {
        owner_id: OWNER.into(),
        live_voice: phone.live_voice.clone(),
        session_id: "phone-room".into(),
        agent_id: "call-agent".into(),
        instruction: "Ask for opening hours.".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };
    let super::PlaceOutcome::Placed(placed) = phone
        .service
        .place_for_agent("+491701234567", binding, person())
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let dialled = phone.modem.list_calls("0").await.unwrap().remove(0);

    // Callee answers while live voice startup pauses on the opening turn.
    phone.modem.remote_answer("0", &dialled.id).unwrap();
    let reconcile_task = {
        let service = Arc::clone(&phone.service);
        tokio::spawn(async move { service.reconcile(600).await })
    };
    tokio::time::timeout(Duration::from_secs(5), opening_rx)
        .await
        .expect("live voice startup should reach response.create")
        .unwrap();
    assert_eq!(
        phone.service.live_voice_sessions().active_session_count(),
        1,
        "live voice duplex session is open during startup"
    );

    // Person takes over before start_engine finishes opening audio.
    let taken = phone
        .service
        .take_over(&placed.call_id, person())
        .await
        .unwrap();
    assert_eq!(taken.handler, CallHandler::Person);

    // Release startup: start_answered_agent_voice must close the started duplex engine cleanly.
    let _ = release_tx.send(());
    reconcile_task.await.unwrap().unwrap();
    assert_eq!(
        phone.service.live_voice_sessions().active_session_count(),
        0,
        "started live voice duplex session must be closed when takeover wins during startup"
    );
    let open = phone.service.open_call(&placed.call_id).unwrap();
    assert_eq!(open.handler, CallHandler::Person);
    assert!(!open.audit.disclosure_played);

    server.abort();
}

/// Simulates `AlsaCallAudioSink` on OnePlus 6 `hw:0,3` where cold `aplay` startup takes ~60 ms
/// while writing to an already-warmed handle is instantaneous.
struct SlowColdSpawnSink {
    spawn_delay: Duration,
    state: Mutex<SlowSinkState>,
}

#[derive(Default)]
struct SlowSinkState {
    warm: bool,
    written: bool,
    spawns: u64,
    stops: usize,
    bytes: usize,
}

impl SlowColdSpawnSink {
    fn new(spawn_delay: Duration) -> Self {
        Self {
            spawn_delay,
            state: Mutex::default(),
        }
    }

    fn bytes_written(&self) -> usize {
        self.state.lock().unwrap().bytes
    }

    fn stop_count(&self) -> usize {
        self.state.lock().unwrap().stops
    }

    fn ensure_warm(&self, state: &mut SlowSinkState) {
        if !state.warm {
            std::thread::sleep(self.spawn_delay);
            state.warm = true;
            state.written = false;
            state.spawns += 1;
        }
    }
}

impl super::agent_loop::CallAudioSink for SlowColdSpawnSink {
    fn warm_playback(&self) -> Result<(), DaemonError> {
        let mut state = self.state.lock().unwrap();
        self.ensure_warm(&mut state);
        Ok(())
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        let mut state = self.state.lock().unwrap();
        if state.warm && state.written {
            state.warm = false;
            state.written = false;
        }
        Ok(())
    }

    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        if pcm_16khz_s16le.is_empty() {
            return Ok(());
        }
        let mut state = self.state.lock().unwrap();
        self.ensure_warm(&mut state);
        state.written = true;
        state.bytes += pcm_16khz_s16le.len();
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        let mut state = self.state.lock().unwrap();
        state.stops += 1;
        state.warm = false;
        state.written = false;
        Ok(())
    }

    fn spawn_count(&self) -> u64 {
        self.state.lock().unwrap().spawns
    }
}

/// Row 1245: Live voice must pre-warm a slow playback sink off-loop during caller turns so
/// `SynthFirstAudio -> FirstAudioOut` avoids the ~60 ms cold `aplay` spawn stall, while real
/// mid-reply barge-in still calls `stop_playback` immediately.
#[tokio::test]
async fn row1245_live_voice_prewarms_slow_sink_across_turns_and_preserves_barge_in() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1245-live-warm-sink",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let slow_sink = Arc::new(SlowColdSpawnSink::new(Duration::from_millis(60)));
    phone.voice.set_sink_override(slow_sink.clone());

    let (call_id, _modem_call, conversation) = phone.agent_answers().await.unwrap();
    voice
        .until_received("conversation.item.create", |frame| {
            frame["item"]["role"] == "system"
        })
        .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while slow_sink.bytes_written() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "opening reply never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        slow_sink.stop_count(),
        0,
        "idle line must not invoke stop_playback before any barge-in"
    );

    // 3 normal caller turns: StopPlayback arrives on an idle line, recycles the drained handle,
    // and pre-warms in the background during caller speech (~120 ms > 60 ms spawn delay).
    for idx in 0..3 {
        let before_bytes = slow_sink.bytes_written();
        voice
            .send
            .send(json!({"type": "input_audio_buffer.speech_started"}))
            .unwrap();
        // Realistic caller utterance time gives background warm_playback time to complete.
        tokio::time::sleep(Duration::from_millis(120)).await;
        for frame in [
            json!({"type": "input_audio_buffer.speech_stopped"}),
            json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": format!("Warm turn {idx}.")
            }),
        ] {
            voice.send.send(frame).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
        for frame in reply(&format!("Warm reply {idx}.")) {
            voice.send.send(frame).unwrap();
        }
        let turn_deadline = Instant::now() + Duration::from_secs(5);
        while slow_sink.bytes_written() < before_bytes + 6_400 || conversation.is_agent_speaking() {
            assert!(Instant::now() < turn_deadline, "turn {idx} never finished");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            heard(&conversation).await,
            Heard::Reply(format!("Warm turn {idx}."))
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    assert_eq!(
        slow_sink.stop_count(),
        0,
        "idle StopPlayback events must recycle+warm instead of killing via stop_playback"
    );
    let timing_before_barge = conversation
        .voice_timing()
        .expect("live voice recorded per-turn timing");
    let synth_to_out = timing_before_barge
        .stages
        .iter()
        .find(|stage| {
            stage.from == CallVoiceStage::SynthFirstAudio
                && stage.to == CallVoiceStage::FirstAudioOut
        })
        .expect("SynthFirstAudio -> FirstAudioOut stage recorded");
    assert!(
        synth_to_out.count >= 3,
        "expected >= 3 timed replies: {timing_before_barge:?}"
    );
    assert!(
        synth_to_out.p95_ms.unwrap_or(u64::MAX) <= 15,
        "warmed sink must avoid the 60 ms cold-spawn stall on SynthFirstAudio -> FirstAudioOut: {synth_to_out:?}"
    );

    // Now prove real mid-reply barge-in still halts playback immediately via stop_playback.
    let before_barge_bytes = slow_sink.bytes_written();
    for frame in reply_lasting("Let me read the entire schedule slowly.", 2_000) {
        voice.send.send(frame).unwrap();
    }
    let barge_deadline = Instant::now() + Duration::from_secs(5);
    while slow_sink.bytes_written() < before_barge_bytes + 6_400
        || !conversation.is_agent_speaking()
    {
        assert!(Instant::now() < barge_deadline, "long reply never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for frame in [
        json!({"type": "input_audio_buffer.speech_started"}),
        json!({"type": "input_audio_buffer.speech_stopped"}),
        json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "Stop, just Friday."
        }),
    ] {
        voice.send.send(frame).unwrap();
    }
    assert_eq!(
        heard(&conversation).await,
        Heard::Interrupted("Stop, just Friday.".into())
    );
    assert!(
        slow_sink.stop_count() >= 1,
        "mid-reply barge-in must call stop_playback immediately"
    );

    let _ = phone.service.agent_hang_up(&call_id, None, "Done.").await;
}

/// Row 1334: the service answers into a pause of the caller. The reply is made but never heard, its question never
/// reaches the call agent, and the agent hears the caller's whole turn once.
#[tokio::test]
async fn row1334_a_reply_made_in_a_pause_is_never_heard_when_the_caller_goes_on() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1334-pause",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "the opening never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let opening = phone.voice.sink.pcm_bytes().len();
    let say = |frames: Vec<Value>| {
        for frame in frames {
            voice.send.send(frame).unwrap();
        }
    };
    let started = || json!({"type": "input_audio_buffer.speech_started"});
    let stopped = || json!({"type": "input_audio_buffer.speech_stopped"});
    let words = |text: &str| json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": text});

    // The caller goes on 0.2 s after the service ended their turn, before the hold is over.
    let audio = reply("I do not know that yet.")[1].clone();
    say(vec![
        started(),
        stopped(),
        words("Hi, this is Alex."),
        json!({"type": "response.created"}),
        json!({"type": "response.output_item.added", "item": {"id": "item_early"}}),
        audio,
        json!({"type": "response.function_call_arguments.done", "call_id": "early",
               "name": "ask_chariox_agent", "arguments": "{\"prompt\": \"Who is Alex?\"}"}),
    ]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    say(vec![
        started(),
        json!({"type": "response.done", "response": {"status": "cancelled", "usage": {
            "output_token_details": {"audio_tokens": 12}}}}),
    ]);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(
        phone.voice.sink.pcm_bytes().len(),
        opening,
        "the reply made in the pause never reaches the line"
    );
    let removed = voice
        .until_received("conversation.item.delete", |_| true)
        .await;
    assert_eq!(removed["item_id"], "item_early");
    assert_eq!(voice.received("response.cancel").len(), 1);

    say(vec![stopped(), words("Can he call me back?")]);
    say(reply("Of course."));
    assert_eq!(
        heard(&conversation).await,
        Heard::Reply("Hi, this is Alex. Can he call me back?".into()),
        "one turn, with nothing of the dropped reply's question before it"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while phone.voice.sink.pcm_bytes().len() < opening + 6_400 {
        assert!(Instant::now() < deadline, "the real reply never played");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(phone.voice.sink.pcm_bytes().len(), opening + 6_400);
    assert_eq!(
        conversation.take_voice_lines().last().unwrap(),
        "Of course."
    );
    let timing = conversation.voice_timing().unwrap();
    assert_eq!(
        (timing.interrupted, timing.unanswered),
        (0, 0),
        "a pause is no interruption and no unanswered turn: {timing:?}"
    );
    let _ = phone.service.agent_hang_up(&call_id, None, "Done.").await;
}

/// Row 1334: a reply that is ready early waits for one second of silence, and two when the words lead on to more.
#[tokio::test]
async fn row1334_a_reply_that_is_ready_early_waits_until_the_caller_has_finished() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let phone = Phone::new(
        "row1334-hold",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone.voice.sink.pcm_bytes().len() < 6_400 || conversation.is_agent_speaking() {
        assert!(Instant::now() < deadline, "the opening never finished");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The service has heard half a second of silence when it tells us.
    // A click after the sentence is a part without words; the service says so, or that it did not understand it.
    let click = |words: Value| {
        vec![
            json!({"type": "input_audio_buffer.speech_started"}),
            json!({"type": "input_audio_buffer.speech_stopped"}),
            words,
        ]
    };
    let empty =
        json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": ""});
    let unclear =
        json!({"type": "conversation.item.input_audio_transcription.failed", "error": {}});
    for (text, then, at_least, at_most) in [
        ("Can he call me back?", vec![], 480, 1_200),
        ("Can he call me today?", click(empty), 480, 1_200),
        ("Can he call me soon?", click(unclear), 480, 1_200),
        ("Mi número es.", vec![], 1_480, 2_400),
    ] {
        let before = phone.voice.sink.pcm_bytes().len();
        let mut frames = vec![
            json!({"type": "input_audio_buffer.speech_started"}),
            json!({"type": "input_audio_buffer.speech_stopped"}),
            json!({"type": "conversation.item.input_audio_transcription.completed",
                   "transcript": text}),
        ];
        frames.extend(then);
        frames.extend(reply("Okay."));
        let sent = Instant::now();
        for frame in frames {
            voice.send.send(frame).unwrap();
        }
        while phone.voice.sink.pcm_bytes().len() == before {
            assert!(sent.elapsed() < Duration::from_secs(5), "no reply: {text}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let waited = sent.elapsed().as_millis();
        assert!(
            (at_least..at_most).contains(&waited),
            "{text}: the reply came after {waited} ms"
        );
        while conversation.is_agent_speaking() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let setup = voice.received("session.update");
    assert_eq!(
        setup[0]["session"]["audio"]["input"]["turn_detection"]["type"],
        "server_vad"
    );
    let _ = phone.service.agent_hang_up(&call_id, None, "Done.").await;
}

const TAKES_OVER: &str = "I'm taking over the call from here.";

impl Phone {
    fn hand_over_binding(&self) -> AgentBinding {
        AgentBinding {
            owner_id: OWNER.into(),
            live_voice: self.live_voice.clone(),
            session_id: "phone-room".into(),
            agent_id: "call-agent".into(),
            instruction: "Take the order.".into(),
            opening: Some(TAKES_OVER.into()),
            context: super::context::CallContext::default(),
            system_prompt_additions: None,
        }
    }

    /// The person talks on a call while the agent's first words are made.
    async fn person_talks_with_words_ready(&self) -> String {
        self.modem
            .simulate_incoming_call("0", "+491701234567")
            .unwrap();
        let ringing = self.service.reconcile(12 * 60).await.unwrap().remove(0);
        self.service
            .answer(
                &ringing.call_id,
                CallActor::Person {
                    client: "phone".into(),
                },
            )
            .await
            .unwrap();
        self.service.audio_settled().await;
        self.service
            .prepare_hand_over(vec![self.hand_over_binding()]);
        let kept = self._dir.path().join("calls/openings");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_dir(&kept).is_ok_and(|files| {
            files
                .flatten()
                .any(|file| file.path().extension().is_some_and(|ext| ext == "pcm"))
        }) {
            assert!(Instant::now() < deadline, "the first words were never made");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        ringing.call_id
    }

    async fn hand_over(&self, call_id: &str) -> Arc<AgentConversation> {
        self.service
            .hand_to_agent(
                call_id,
                self.hand_over_binding(),
                CallActor::Person {
                    client: "phone".into(),
                },
            )
            .await
            .unwrap()
            .1
    }
}

/// The caller hears the agent within a second of the press although the voice service takes longer to connect. What the
/// caller says meanwhile is answered, the voice never repeats the first words, and the service that made them learned
/// nothing about the call (row 1845).
#[tokio::test]
async fn row_1845_the_agents_first_words_do_not_wait_for_the_voice_service() {
    let connects_in = Duration::from_millis(1_500);
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, connects_in),
    ])
    .await;
    let phone = Phone::new(
        "row1845-first-words",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let call_id = phone.person_talks_with_words_ready().await;
    let made_for = voice.received("session.update");
    assert_eq!(made_for.len(), 1);
    let made_for = made_for[0].to_string();
    assert!(made_for.contains(TAKES_OVER));
    for private in ["Take the order", "+49170", "1234567"] {
        assert!(!made_for.contains(private), "{private}: {made_for}");
    }

    let pressed = Instant::now();
    let conversation = phone.hand_over(&call_id).await;
    while phone.voice.sink.total_bytes_written() == 0 {
        assert!(pressed.elapsed() < Duration::from_secs(10), "no sound");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let first_sound = pressed.elapsed();
    println!("press to the first sound: {first_sound:?}, the service connects in {connects_in:?}");
    assert!(first_sound < Duration::from_secs(1), "{first_sound:?}");
    assert_eq!(voice.received("session.update").len(), 1);
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Duplex);

    // The caller answers at once, before the voice is there.
    tokio::time::sleep(Duration::from_millis(400)).await;
    phone.caller_speaks();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut said = Vec::new();
    while !said.iter().any(|line| line == "Two it is.") {
        assert!(Instant::now() < deadline, "no answer: {said:?}");
        said.extend(conversation.take_voice_lines());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        said.len(),
        2,
        "the first words once, then the answer: {said:?}"
    );
    assert!(said[0].contains(TAKES_OVER));
    let sessions = voice.received("session.update");
    assert_eq!(sessions.len(), 2);
    let instructions = sessions[1]["session"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("You have just said to the caller"));
    assert!(instructions.contains(TAKES_OVER) && instructions.contains("Take the order."));
    assert_eq!(
        voice.received("response.create").len(),
        1,
        "only the first words were asked for"
    );
}

/// The voice service does not come: after the first words the phone's own voice goes on, without a second greeting and
/// without an apology for a break nobody heard (row 1845).
#[tokio::test]
async fn row_1845_the_phones_voice_goes_on_when_the_service_does_not_come() {
    let voice = LoopbackVoice::start_each(&[(Service::Talks, Duration::ZERO)]).await;
    let phone = Phone::new(
        "row1845-no-service",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let call_id = phone.person_talks_with_words_ready().await;
    let conversation = phone.hand_over(&call_id).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while phone
        .service
        .open_call(&call_id)
        .unwrap()
        .audit
        .voice_fallback
        .is_none()
    {
        assert!(Instant::now() < deadline, "the call never went on");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        phone.voice.sink.total_bytes_written() >= 6_000,
        "the first words"
    );
    // The agent hears of the change first, as in every fallback; its next words are spoken.
    assert!(matches!(
        conversation.speak("", true).await.0,
        Heard::VoiceChanged(_)
    ));
    assert_eq!(
        conversation.speak("What can I write down?", false).await.0,
        Heard::Queued
    );
    while phone.voice.spoken().is_empty() {
        assert!(Instant::now() < deadline, "the phone's voice never spoke");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(phone.voice.spoken(), ["What can I write down?"]);
}

impl Phone {
    /// The first words of a hand-over were heard to their end once, the caller said nothing, and the phone's own voice
    /// went on without a word of its own. `voice_is` is what the call says of the live voice.
    async fn first_words_then_the_phones_voice(
        &self,
        call_id: &str,
        conversation: &AgentConversation,
        voice_is: &str,
    ) {
        let whole = std::fs::read_dir(self._dir.path().join("calls/openings"))
            .unwrap()
            .flatten()
            .find(|file| file.path().extension().is_some_and(|ext| ext == "pcm"))
            .expect("the kept words")
            .metadata()
            .unwrap()
            .len() as usize;
        let note = || {
            let call = self.service.open_call(call_id).unwrap();
            call.audit.voice_fallback
        };
        until("the phone's own voice goes on", || note().is_some()).await;
        assert!(note().unwrap().contains(voice_is), "{:?}", note());
        let heard = self.voice.sink.total_bytes_written();
        assert!(
            heard >= whole && heard < whole + VAD_FRAME_BYTES,
            "the first words whole: {heard} of {whole}"
        );
        assert!(matches!(
            conversation.speak("", true).await.0,
            Heard::VoiceChanged(_)
        ));
        assert_eq!(
            conversation.speak("What can I write down?", false).await.0,
            Heard::Queued
        );
        until("the phone's own voice talks", || {
            !self.voice.spoken().is_empty()
        })
        .await;
        assert_eq!(
            self.voice.spoken(),
            ["What can I write down?"],
            "no second greeting and no apology"
        );
    }
}

/// The service lets the call in and refuses it at once, as an account without credit does: the caller still hears the
/// first words whole, and no apology (row 1845).
#[tokio::test]
async fn row_1845_a_service_that_refuses_after_it_connected_never_cuts_the_first_words() {
    // It connects while the first words play, or only after them.
    for (name, connects_in) in [
        ("row1845-refused", Duration::ZERO),
        ("row1845-refused-late", Duration::from_millis(1_500)),
    ] {
        let voice = LoopbackVoice::start_each(&[
            (Service::Talks, Duration::ZERO),
            (Service::NoCreditAtSetup, connects_in),
        ])
        .await;
        let phone = Phone::new(
            name,
            Keys {
                saved: vec!["openai"],
                locked: false,
            },
            &voice.url,
            LiveVoiceSettings::default(),
        )
        .await;
        let call_id = phone.person_talks_with_words_ready().await;
        let conversation = phone.hand_over(&call_id).await;
        phone
            .first_words_then_the_phones_voice(&call_id, &conversation, "credit")
            .await;
    }
}

/// A caller too quiet for the phone's own loudness check, whom the service understood: when the service then breaks, the
/// caller hears that the line had a problem (row 1845).
#[tokio::test]
async fn row_1845_a_quiet_caller_the_service_understood_gets_the_apology_when_it_breaks() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::ZERO),
    ])
    .await;
    let phone = Phone::new(
        "row1845-quiet-caller",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let call_id = phone.person_talks_with_words_ready().await;
    let conversation = phone.hand_over(&call_id).await;
    // The service gets nothing of the caller before the first words are over, so it understands nothing before.
    until("the first words are over and the voice is there", || {
        voice.received("session.update").len() == 2
            && phone.voice.sink.total_bytes_written() > 0
            && !conversation.is_agent_speaking()
    })
    .await;
    voice
        .send
        .send(
            json!({"type": "conversation.item.input_audio_transcription.completed",
                     "transcript": "Two pizzas, please."}),
        )
        .unwrap();
    until_line(&phone, &call_id, "Two pizzas, please.").await;
    voice.send.send(no_credit()).unwrap();
    // The phone's own voice says it sentence by sentence.
    until("the phone's own voice says the apology", || {
        phone.voice.spoken().join(" ").contains(VOICE_RESUMED)
    })
    .await;
    assert!(
        phone.voice.spoken().join(" ").starts_with(VOICE_RESUMED),
        "the apology comes first: {:?}",
        phone.voice.spoken()
    );
}

/// The service takes the connection and never answers it: seconds after the first words the phone's own voice goes on,
/// and the caller never waits for the connection's own limits (row 1845).
#[tokio::test]
async fn row_1845_a_service_that_never_answers_does_not_leave_the_caller_in_silence() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_secs(60)),
    ])
    .await;
    let phone = Phone::new(
        "row1845-never-answers",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let call_id = phone.person_talks_with_words_ready().await;
    let pressed = Instant::now();
    let conversation = phone.hand_over(&call_id).await;
    phone
        .first_words_then_the_phones_voice(&call_id, &conversation, "did not answer in time")
        .await;
    assert!(
        pressed.elapsed() < Duration::from_secs(8),
        "{:?}",
        pressed.elapsed()
    );
    until("the connection given up holds no place", || {
        phone.service.live_voice_sessions().active_session_count() == 0
    })
    .await;
}

/// A live call whose opening line is over, with the person's own output beside the line.
async fn talking_with_an_ear(
    name: &str,
    voice: &LoopbackVoice,
) -> (
    Phone,
    String,
    Arc<AgentConversation>,
    Arc<BufferCallAudioSink>,
) {
    let phone = Phone::new(
        name,
        Keys {
            saved: vec![if voice.service == Service::Gemini {
                "gemini"
            } else {
                "openai"
            }],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let ear = Arc::new(BufferCallAudioSink::new());
    *phone.voice.person.lock().unwrap() = Some(ear.clone());
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    until("the opening line is over", || {
        phone.voice.sink.total_bytes_written() >= 6_000 && !conversation.is_agent_speaking()
    })
    .await;
    (phone, call_id, conversation, ear)
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl LoopbackVoice {
    fn says(&self, text: &str, ms: usize) {
        let frames = if self.service == Service::Gemini {
            gemini_reply_lasting(text, ms)
        } else {
            reply_lasting(text, ms)
        };
        for frame in frames {
            self.send.send(frame).unwrap();
        }
    }

    /// The service hears the caller and answers.
    fn answers(&self, caller: &str, text: &str, ms: usize) {
        for frame in [
            json!({"type": "input_audio_buffer.speech_started"}),
            json!({"type": "input_audio_buffer.speech_stopped"}),
            json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": caller}),
        ] {
            self.send.send(frame).unwrap();
        }
        self.says(text, ms);
    }
}

impl Phone {
    async fn mute(&self, call_id: &str, muted: bool) {
        self.service
            .set_audio_route(call_id, muted, false)
            .await
            .unwrap();
    }

    fn agent_lines(&self, call_id: &str) -> Vec<String> {
        self.service
            .lines(call_id, 0)
            .into_iter()
            .filter(|line| line.speaker == CallTranscriptSpeaker::Agent)
            .map(|line| line.text)
            .collect()
    }
}

/// 16 kHz mono, 16 bit.
const BYTES_PER_MS: usize = 32;

fn about(bytes: usize, ms: usize) -> bool {
    bytes.abs_diff(ms * BYTES_PER_MS) <= 25 * BYTES_PER_MS
}

/// "Mute agent" on a live voice: the reply on the line goes on for the person alone. A reply that starts meanwhile
/// waits whole; the caller's next words replace it; the unmute plays it to both (row 1845).
#[tokio::test]
async fn row_1845_a_live_reply_that_starts_while_muted_waits_for_the_unmute() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let (phone, call_id, conversation, ear) =
        talking_with_an_ear("row1845-live-mute", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());

    voice.answers("One pizza.", "One pizza, noted.", 600);
    until("the reply is on the line", || {
        line.total_bytes_written() >= sent + 100 * BYTES_PER_MS
    })
    .await;
    phone.mute(&call_id, true).await;
    let silent_at = line.total_bytes_written();
    until("the person hears the reply out", || {
        about(ear.total_bytes_written() - heard, 600) && !conversation.is_agent_speaking()
    })
    .await;
    assert_eq!(line.total_bytes_written(), silent_at);
    let heard = ear.total_bytes_written();

    for (caller, reply) in [
        ("Is it hot?", "Yes, it is hot."),
        ("With cheese?", "Yes, with cheese."),
    ] {
        voice.answers(caller, reply, 300);
        until("the caller's words arrive", || {
            phone
                .service
                .lines(&call_id, 0)
                .iter()
                .any(|line| line.text == caller)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            ear.total_bytes_written(),
            heard,
            "{reply}: not for the person"
        );
        assert_eq!(
            line.total_bytes_written(),
            silent_at,
            "{reply}: not for the caller"
        );
        assert!(!conversation.is_agent_speaking(), "nobody hears the agent");
        assert!(!phone.agent_lines(&call_id).contains(&reply.to_owned()));
    }

    phone.mute(&call_id, false).await;
    until("the caller hears the last reply whole", || {
        about(line.total_bytes_written() - silent_at, 300) && !conversation.is_agent_speaking()
    })
    .await;
    assert_eq!(
        ear.total_bytes_written() - heard,
        line.total_bytes_written() - silent_at,
        "both hear it"
    );
    let lines = phone.agent_lines(&call_id);
    assert!(lines.contains(&"One pizza, noted.".to_owned()), "{lines:?}");
    assert_eq!(lines.last().unwrap(), "Yes, with cheese.");
    assert!(
        !lines.contains(&"Yes, it is hot.".to_owned()),
        "nobody ever heard it: {lines:?}"
    );
    let timing = conversation.voice_timing().unwrap();
    assert_eq!(timing.interrupted, 0, "a waiting reply is not interrupted");
    let slowest = timing.stages.iter().filter_map(|stage| stage.p95_ms).max();
    assert!(
        slowest < Some(400),
        "the wait is not the voice's: {timing:?}"
    );
}

/// Gemini Live's order: it stops nothing when the caller speaks after a finished turn. The answer to what they say now
/// replaces the one that waits for the unmute; a second part without the caller in between joins it (row 1845).
#[tokio::test]
async fn row_1845_the_answer_to_new_words_replaces_a_waiting_one_without_a_stop_from_the_service() {
    let voice = LoopbackVoice::start(Service::TalksWithoutMarks).await;
    let (phone, call_id, conversation, ear) =
        talking_with_an_ear("row1845-live-gemini", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());
    let pause = || tokio::time::sleep(Duration::from_millis(300));

    phone.mute(&call_id, true).await;
    phone.caller_speaks();
    pause().await;
    voice.says("Yes, it is hot.", 300);
    pause().await;
    phone.caller_speaks();
    pause().await;
    voice.says("Yes, with cheese.", 300);
    pause().await;
    voice.says("And a drink.", 200);
    pause().await;
    assert_eq!(line.total_bytes_written(), sent);
    assert_eq!(ear.total_bytes_written(), heard);

    phone.mute(&call_id, false).await;
    until("the caller hears the last answer whole", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(
        about(line.total_bytes_written() - sent, 500),
        "only the last answer and its second part: {}",
        line.total_bytes_written() - sent
    );
    assert_eq!(
        ear.total_bytes_written() - heard,
        line.total_bytes_written() - sent,
        "both hear it"
    );
    let lines = phone.agent_lines(&call_id);
    assert!(
        lines.ends_with(&["Yes, with cheese.".to_owned(), "And a drink.".to_owned()]),
        "{lines:?}"
    );
    assert!(!lines.contains(&"Yes, it is hot.".to_owned()), "{lines:?}");
}

/// The person unmutes after the caller spoke and before the new answer starts: the answer to the old words is not played,
/// neither then nor before the new one (row 1845).
#[tokio::test]
async fn row_1845_an_unmute_before_the_new_answer_does_not_play_the_old_one() {
    let voice = LoopbackVoice::start(Service::TalksWithoutMarks).await;
    let (phone, call_id, conversation, ear) =
        talking_with_an_ear("row1845-live-gemini-early", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());
    let pause = || tokio::time::sleep(Duration::from_millis(300));

    phone.mute(&call_id, true).await;
    phone.caller_speaks();
    pause().await;
    voice.says("Yes, it is hot.", 300);
    pause().await;
    phone.caller_speaks();
    pause().await;
    phone.mute(&call_id, false).await;
    pause().await;
    assert_eq!(line.total_bytes_written(), sent, "nothing for the caller");
    assert_eq!(ear.total_bytes_written(), heard, "nothing for the person");

    voice.says("Yes, with cheese.", 300);
    until("the caller hears the new answer", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(
        about(line.total_bytes_written() - sent, 300),
        "only the new answer: {}",
        line.total_bytes_written() - sent
    );
    let lines = phone.agent_lines(&call_id);
    assert!(
        lines.ends_with(&["Yes, with cheese.".to_owned()]),
        "{lines:?}"
    );
    assert!(!lines.contains(&"Yes, it is hot.".to_owned()), "{lines:?}");
}

/// Coughs and street noise far apart are no words, however many they are: the service answers none of them, so the answer
/// that waits for the unmute stays, whole (row 1845).
#[tokio::test]
async fn row_1845_scattered_noise_of_the_caller_never_drops_a_waiting_answer() {
    let voice = LoopbackVoice::start(Service::TalksWithoutMarks).await;
    let (phone, call_id, conversation, _ear) =
        talking_with_an_ear("row1845-live-gemini-noise", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let sent = line.total_bytes_written();
    let pause = || tokio::time::sleep(Duration::from_millis(300));

    phone.mute(&call_id, true).await;
    phone.caller_speaks();
    pause().await;
    voice.says("Yes, it is hot.", 300);
    pause().await;
    // 100 ms each with a pause between them, 600 ms in all.
    for _ in 0..6 {
        phone.voice.speech(5);
        phone.voice.silence(10);
    }
    pause().await;
    assert_eq!(line.total_bytes_written(), sent, "it waits");

    phone.mute(&call_id, false).await;
    until("the caller hears the answer whole", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(
        about(line.total_bytes_written() - sent, 300),
        "the whole answer: {}",
        line.total_bytes_written() - sent
    );
    let lines = phone.agent_lines(&call_id);
    assert!(
        lines.ends_with(&["Yes, it is hot.".to_owned()]),
        "{lines:?}"
    );
}

/// What the service or the phone took for the caller's voice can have been a noise, and a reply without a sound is no
/// answer: with neither words nor a new answer the waiting one is played, whole and a little later (row 1845).
#[tokio::test]
async fn row_1845_a_waiting_answer_outlives_a_long_noise_and_a_reply_without_a_sound() {
    for (service, name) in [
        (Service::TalksWithoutMarks, "row1845-live-long-noise"),
        (Service::Talks, "row1845-live-false-start"),
    ] {
        let voice = LoopbackVoice::start(service).await;
        let (phone, call_id, conversation, ear) = talking_with_an_ear(name, &voice).await;
        let line = Arc::clone(&phone.voice.sink);
        let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());
        let pause = || tokio::time::sleep(Duration::from_millis(300));

        phone.mute(&call_id, true).await;
        voice.says("Yes, it is hot.", 300);
        pause().await;
        if service == Service::Talks {
            for kind in ["speech_started", "speech_stopped"] {
                let frame = json!({"type": format!("input_audio_buffer.{kind}")});
                voice.send.send(frame).unwrap();
            }
            for kind in ["created", "done"] {
                let frame = json!({"type": format!("response.{kind}")});
                voice.send.send(frame).unwrap();
            }
        } else {
            phone.voice.speech(40);
            phone.voice.silence(10);
        }
        pause().await;
        phone.mute(&call_id, false).await;
        pause().await;
        assert_eq!(
            line.total_bytes_written(),
            sent,
            "{name}: in doubt at first"
        );

        until("the caller hears the answer whole", || {
            line.total_bytes_written() > sent && !conversation.is_agent_speaking()
        })
        .await;
        assert!(
            about(line.total_bytes_written() - sent, 300),
            "{name}: the whole answer: {}",
            line.total_bytes_written() - sent
        );
        assert_eq!(
            ear.total_bytes_written() - heard,
            line.total_bytes_written() - sent,
            "{name}: both hear it"
        );
        let lines = phone.agent_lines(&call_id);
        assert!(
            lines.ends_with(&["Yes, it is hot.".to_owned()]),
            "{name}: {lines:?}"
        );
    }
}

/// Recognised words make the waiting answer outdated for good, also when the new one takes long (row 1845).
#[tokio::test]
async fn row_1845_recognised_words_take_the_waiting_answer_away() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let (phone, call_id, conversation, _ear) =
        talking_with_an_ear("row1845-live-words", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let sent = line.total_bytes_written();

    phone.mute(&call_id, true).await;
    voice.says("Yes, it is hot.", 300);
    tokio::time::sleep(Duration::from_millis(300)).await;
    for frame in [
        json!({"type": "input_audio_buffer.speech_started"}),
        json!({"type": "input_audio_buffer.speech_stopped"}),
        json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "With cheese?"}),
    ] {
        voice.send.send(frame).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    phone.mute(&call_id, false).await;
    tokio::time::sleep(super::live_voice::DOUBT + Duration::from_millis(300)).await;
    assert_eq!(line.total_bytes_written(), sent, "the old answer is gone");

    voice.says("Yes, with cheese.", 300);
    until("the caller hears the new answer", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(about(line.total_bytes_written() - sent, 300));
    let lines = phone.agent_lines(&call_id);
    assert!(!lines.contains(&"Yes, it is hot.".to_owned()), "{lines:?}");
    assert_eq!(lines.last().unwrap(), "Yes, with cheese.");
}

/// Gemini gives the caller's whole line only once it answers, but the recognised pieces before: the first of them takes
/// the waiting answer away, after a short "No" too, and also when the new one takes longer than the time in doubt
/// (row 1845).
#[tokio::test]
async fn row_1845_words_that_gemini_recognised_take_the_waiting_answer_away_before_the_new_one() {
    // Frames of 20 ms, and the pieces of the words.
    let cases = [(40, vec!["With ", "cheese?"]), (8, vec!["No."])];
    for (idx, (frames, pieces)) in cases.into_iter().enumerate() {
        let voice = LoopbackVoice::start(Service::Gemini).await;
        let (phone, call_id, conversation, ear) =
            talking_with_an_ear(&format!("row1845-live-gemini-words-{idx}"), &voice).await;
        let line = Arc::clone(&phone.voice.sink);
        let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());
        let pause = || tokio::time::sleep(Duration::from_millis(300));

        phone.mute(&call_id, true).await;
        voice.says("Yes, it is hot.", 300);
        pause().await;
        phone.voice.speech(frames);
        phone.voice.silence(10);
        pause().await;
        for piece in &pieces {
            let frame = json!({"serverContent": {"inputTranscription": {"text": piece}}});
            voice.send.send(frame).unwrap();
        }
        pause().await;
        phone.mute(&call_id, false).await;
        tokio::time::sleep(super::live_voice::DOUBT + Duration::from_millis(300)).await;
        assert_eq!(
            line.total_bytes_written(),
            sent,
            "{pieces:?}: nothing for the caller"
        );
        assert_eq!(
            ear.total_bytes_written(),
            heard,
            "{pieces:?}: nothing for the person"
        );

        voice.says("All right.", 300);
        until("the caller hears the new answer", || {
            line.total_bytes_written() > sent && !conversation.is_agent_speaking()
        })
        .await;
        assert!(
            about(line.total_bytes_written() - sent, 300),
            "{pieces:?}: only the new answer: {}",
            line.total_bytes_written() - sent
        );
        let lines = phone.agent_lines(&call_id);
        assert!(!lines.contains(&"Yes, it is hot.".to_owned()), "{lines:?}");
        assert_eq!(lines.last().unwrap(), "All right.");
    }
}

/// Gemini writes `<noise>` for a sound that is no word. It takes nothing away: the answer plays whole after the unmute,
/// and the marker is not in the transcript (row 1845).
#[tokio::test]
async fn row_1845_geminis_marker_for_a_noise_does_not_take_the_waiting_answer_away() {
    let voice = LoopbackVoice::start(Service::Gemini).await;
    let (phone, call_id, conversation, _ear) =
        talking_with_an_ear("row1845-live-gemini-noise", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let sent = line.total_bytes_written();
    let pause = || tokio::time::sleep(Duration::from_millis(300));

    phone.mute(&call_id, true).await;
    voice.says("Yes, it is hot.", 300);
    pause().await;
    phone.voice.speech(8);
    phone.voice.silence(10);
    pause().await;
    voice
        .send
        .send(json!({"serverContent": {"inputTranscription": {"text": "<noise>"}}}))
        .unwrap();
    pause().await;
    phone.mute(&call_id, false).await;
    until("the caller hears the answer whole", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(
        about(line.total_bytes_written() - sent, 300),
        "the whole answer: {}",
        line.total_bytes_written() - sent
    );
    assert_eq!(
        phone.agent_lines(&call_id).last().unwrap(),
        "Yes, it is hot."
    );
    let lines = phone.service.lines(&call_id, 0);
    assert!(lines.iter().all(|line| !line.text.contains("noise")));
}

/// OpenAI recognises the caller's words only at the end of their turn. Until then the old answer does not talk over a
/// caller who goes on after the unmute, and the words then take it away (row 1845).
#[tokio::test]
async fn row_1845_an_old_answer_does_not_play_over_a_caller_who_talks_on_after_the_unmute() {
    let voice = LoopbackVoice::start(Service::TalksWithoutMarks).await;
    let (phone, call_id, conversation, ear) =
        talking_with_an_ear("row1845-live-talks-on", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());

    phone.mute(&call_id, true).await;
    voice.says("Yes, it is hot.", 300);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let words = phone.lasting_sound();
    voice
        .send
        .send(json!({"type": "input_audio_buffer.speech_started"}))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    phone.mute(&call_id, false).await;
    tokio::time::sleep(super::live_voice::DOUBT + Duration::from_secs(1)).await;
    words.abort();
    for frame in [
        json!({"type": "input_audio_buffer.speech_stopped"}),
        json!({"type": "conversation.item.input_audio_transcription.completed",
               "transcript": "No, I meant the other one, the one with cheese."}),
    ] {
        voice.send.send(frame).unwrap();
    }
    tokio::time::sleep(super::live_voice::DOUBT + Duration::from_millis(300)).await;
    assert_eq!(line.total_bytes_written(), sent, "nothing for the caller");
    assert_eq!(ear.total_bytes_written(), heard, "nothing for the person");

    voice.says("All right.", 300);
    until("the caller hears the new answer", || {
        line.total_bytes_written() > sent && !conversation.is_agent_speaking()
    })
    .await;
    assert!(
        about(line.total_bytes_written() - sent, 300),
        "only the new answer: {}",
        line.total_bytes_written() - sent
    );
    let lines = phone.agent_lines(&call_id);
    assert!(!lines.contains(&"Yes, it is hot.".to_owned()), "{lines:?}");
}

/// A noise that never ends, as in a car, is no reason to keep the answer back for ever: it plays a little after the
/// unmute, whole, while the noise goes on, also when the service takes the noise for the caller's turn (row 1845).
#[tokio::test]
async fn row_1845_a_noise_that_goes_on_after_the_unmute_does_not_hold_the_answer() {
    use super::live_voice::{DOUBT, OPEN_TURN};
    for (name, turn, at_most) in [
        ("row1845-live-lasting-noise", false, DOUBT),
        ("row1845-live-lasting-turn", true, OPEN_TURN + DOUBT),
    ] {
        let voice = LoopbackVoice::start(Service::TalksWithoutMarks).await;
        let (phone, call_id, conversation, _ear) = talking_with_an_ear(name, &voice).await;
        let line = Arc::clone(&phone.voice.sink);
        let sent = line.total_bytes_written();

        phone.mute(&call_id, true).await;
        voice.says("Yes, it is hot.", 300);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let noise = phone.lasting_sound();
        if turn {
            voice
                .send
                .send(json!({"type": "input_audio_buffer.speech_started"}))
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        phone.mute(&call_id, false).await;
        let unmuted = Instant::now();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            line.total_bytes_written(),
            sent,
            "{name}: in doubt at first"
        );

        until("the caller hears the answer", || {
            line.total_bytes_written() > sent
        })
        .await;
        assert!(
            unmuted.elapsed() < at_most + Duration::from_secs(1),
            "{name}: {:?}",
            unmuted.elapsed()
        );
        until("the answer is over", || !conversation.is_agent_speaking()).await;
        assert!(!noise.is_finished(), "the noise went on all the time");
        noise.abort();
        assert!(
            about(line.total_bytes_written() - sent, 300),
            "{name}: the whole answer: {}",
            line.total_bytes_written() - sent
        );
        assert_eq!(
            phone.agent_lines(&call_id).last().unwrap(),
            "Yes, it is hot."
        );
    }
}

/// The service starts its next reply while the one before still plays, as after a look at something: the mute lets the
/// first go on for the person and holds the second for both (row 1845).
#[tokio::test]
async fn row_1845_a_mute_between_two_live_replies_holds_only_the_second() {
    let voice = LoopbackVoice::start(Service::Talks).await;
    let (phone, call_id, conversation, ear) = talking_with_an_ear("row1845-live-two", &voice).await;
    let line = Arc::clone(&phone.voice.sink);
    let (sent, heard) = (line.total_bytes_written(), ear.total_bytes_written());

    voice.says("Let me look.", 600);
    voice.says("They open at nine.", 300);
    until("the first reply is on the line", || {
        line.total_bytes_written() >= sent + 100 * BYTES_PER_MS
    })
    .await;
    // The second reply is there, words and sound, before the mute: it waits behind the first.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!phone
        .agent_lines(&call_id)
        .contains(&"They open at nine.".to_owned()));
    phone.mute(&call_id, true).await;
    let silent_at = line.total_bytes_written();
    until("the person hears the first reply out", || {
        about(ear.total_bytes_written() - heard, 600)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let first = ear.total_bytes_written();
    assert!(
        about(first - heard, 600),
        "only the first: {}",
        first - heard
    );
    assert_eq!(line.total_bytes_written(), silent_at);
    assert!(!phone
        .agent_lines(&call_id)
        .contains(&"They open at nine.".to_owned()));

    phone.mute(&call_id, false).await;
    until("both hear the second reply", || {
        about(line.total_bytes_written() - silent_at, 300) && !conversation.is_agent_speaking()
    })
    .await;
    assert_eq!(
        ear.total_bytes_written() - first,
        line.total_bytes_written() - silent_at
    );
    assert_eq!(
        phone.agent_lines(&call_id).last().unwrap(),
        "They open at nine."
    );
}

#[tokio::test]
async fn row2432_mid_call_transient_drop_reconnects_silently_while_capture_stays_open() {
    // First connection drops on first caller speech; second accepts after 40 ms (simulating a brief
    // <=2 s Wi-Fi roam) and answers normally. Capture stays open, no fallback note/banner is shown.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::Talks, Duration::from_millis(40)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-mid-call-reconnect",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Trigger the mid-call drop on connection #1; capture keeps running while connection #2 comes up.
    phone.voice.speech(3);
    voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"]
                .as_str()
                .is_some_and(|s| s.contains("Do NOT repeat your opening greeting"))
        })
        .await;
    // Speak again after reconnect: connection #2 answers live without ever falling back to cascade.
    phone.voice.speech(4);
    until_line(&phone, &call_id, "Two it is.").await;

    assert!(
        conversation.is_live(),
        "call must stay on live voice after brief drop"
    );
    assert!(
        !conversation.live_voice_stopped(),
        "no live_stopped flag for a gap recovered by reconnect"
    );
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Duplex);
    assert_eq!(
        open.audit.voice_fallback, None,
        "person must hear no fallback message for a brief recovered gap"
    );
    assert!(
        !phone.voice.spoken().join(" ").contains(VOICE_RESUMED),
        "cascade apology must not play when live voice reconnected"
    );
    let updates: Vec<String> = voice
        .frames
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f["type"] == "session.update")
        .filter_map(|f| f["session"]["instructions"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        updates.len(),
        2,
        "must have initial + reconnected session.update"
    );
    assert!(
        updates[1].contains("Do NOT repeat your opening greeting"),
        "reconnected session must include continuation instructions: {}",
        updates[1]
    );
}

#[tokio::test]
async fn row2432_mid_call_no_credit_is_never_retried() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::ZERO),
    ])
    .await;
    let phone = Phone::new(
        "row2432-mid-call-no-credit",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    // Inject an OpenAI insufficient_quota error mid-call: must fall back immediately with 0 retries.
    voice.send.send(no_credit()).unwrap();
    let told = heard(&conversation).await;
    assert!(
        matches!(told, Heard::VoiceChanged(_)),
        "expected immediate VoiceChanged on no-credit error, got {told:?}"
    );
    assert!(!conversation.is_live());
    let updates = voice
        .frames
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f["type"] == "session.update")
        .count();
    assert_eq!(
        updates, 1,
        "no-credit error must never trigger a reconnect attempt"
    );
}

#[test]
fn row2432_default_mid_call_retry_schedule_covers_dhcp_roam() {
    let backoffs = super::live_voice::default_mid_call_retry_backoffs();
    let total: Duration = backoffs.iter().copied().sum();
    assert!(
        backoffs.len() >= 5,
        "expected >= 5 retry backoffs, got {}",
        backoffs.len()
    );
    assert!(
        total >= Duration::from_secs(5),
        "mid-call retry backoff sum ({total:?}) must outlast a ~2.5 s Wi-Fi DHCP roam"
    );
}

#[tokio::test]
async fn row2432_mid_call_reconnect_replays_uncommitted_speech_without_repeating() {
    // Connection #1 drops right after receiving the caller's speech (before transcribing or
    // answering). The caller does NOT speak again; connection #2 must receive the buffered
    // uncommitted speech and answer on its own.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::Talks, Duration::from_millis(40)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-uncommitted-speech",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Speak ONCE: triggers the drop on connection #1; never speak again.
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Two it is.").await;
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
}
#[tokio::test]
async fn row2432_mid_call_reconnect_answers_unanswered_caller_transcript() {
    // Connection #1 transcribes the caller's question then drops before sending any reply audio.
    // Connection #2 must proactively receive a speak_now continuation prompt and answer without
    // leaving the caller waiting in silence.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsAfterTranscript, Duration::ZERO),
        (Service::Talks, Duration::from_millis(40)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-unanswered-transcript",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    voice.answers_next("Your flight is at seven.", 120);
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Your flight is at seven.").await;
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
    let updates: Vec<String> = voice
        .frames
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f["type"] == "session.update")
        .filter_map(|f| f["session"]["instructions"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(updates.len(), 2);
    assert!(
        updates[1].contains("What time is my flight?"),
        "reconnected session must include the caller's unanswered question: {}",
        updates[1]
    );
}

#[tokio::test]
async fn row2432_mid_call_reconnect_keeps_playing_buffered_reply_during_gap() {
    // Connection #1 delivers a 600 ms reply and then drops while that reply is still playing out.
    // Playback must finish smoothly during the 160 ms reconnect gap instead of cutting off.
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_millis(160)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-playback-during-reconnect",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    voice.answers_next("I will stay on the line while the network switches.", 600);
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(
        &phone,
        &call_id,
        "I will stay on the line while the network switches.",
    )
    .await;
    let bytes_before_drop = phone.voice.sink.pcm_bytes().len();
    let stops_before_drop = phone.voice.sink.stop_count();
    voice
        .send
        .send(json!({"type": "__drop_connection"}))
        .unwrap();
    voice
        .until_received("session.update", |frame| {
            frame["session"]["instructions"]
                .as_str()
                .is_some_and(|s| s.contains("Do NOT repeat your opening greeting"))
        })
        .await;
    until("buffered reply keeps playing during reconnect", || {
        phone.voice.sink.pcm_bytes().len() >= bytes_before_drop + 6_400
    })
    .await;
    assert_eq!(
        phone.voice.sink.stop_count(),
        stops_before_drop,
        "mid-call reconnect must not cut off an already-buffered reply"
    );
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
}

#[tokio::test]
async fn row2432_clean_peer_close_codes_reconnect_and_finish_interrupted_reply() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_millis(20)),
        (Service::Talks, Duration::from_millis(20)),
        (Service::Talks, Duration::from_millis(20)),
        (Service::Talks, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-clean-close-codes",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    // Close cleanly with 1000, 1008, 1011, 1013 in the same call. On 1011, start a response
    // without finishing it so the drop happens mid-agent-sentence and must resume automatically.
    for (idx, (code, reason)) in [
        (1000u16, "normal closure"),
        (1008u16, "session policy refresh"),
        (1011u16, "internal server error"),
        (1013u16, "try again later"),
    ]
    .into_iter()
    .enumerate()
    {
        let expected_updates = idx + 2;
        if code == 1011 {
            voice
                .send
                .send(json!({"type": "response.created"}))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(25)).await;
            voice.answers_next("Finishing my sentence right after 1011.", 80);
        }
        voice
            .send
            .send(json!({"type": "__close_connection", "code": code, "reason": reason}))
            .unwrap();
        until("reconnected after clean close", || {
            voice.received("session.update").len() >= expected_updates
        })
        .await;
        if code == 1011 {
            until_line(&phone, &call_id, "Finishing my sentence right after 1011.").await;
        }
    }
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
    assert_eq!(
        phone.service.open_call(&call_id).unwrap().audit.voice_mode,
        CallVoiceMode::Duplex
    );
}

#[tokio::test]
async fn row2432_server_error_event_then_close_reconnects_silently() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-error-event-close",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    voice
        .send
        .send(json!({
            "type": "error",
            "error": {
                "type": "server_error",
                "code": "server_error",
                "message": "The server had an error while processing your request."
            }
        }))
        .unwrap();
    until("reconnected after server error event", || {
        voice.received("session.update").len() >= 2
    })
    .await;
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Two it is.").await;
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
}

#[tokio::test]
async fn row2432_setting_refusal_reconnects_with_minimal_setup_and_stops_if_minimal_also_refused() {
    // Part A: peer rejects turn_detection mid-call -> reconnect omits optional tuning settings and continues.
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::RejectsTurnDetection, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-setting-refusal-minimal",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    voice
        .send
        .send(json!({
            "type": "error",
            "error": {
                "type": "invalid_request_error",
                "code": "unsupported_value",
                "param": "session.audio.input.turn_detection",
                "message": "Unsupported value: semantic_vad"
            }
        }))
        .unwrap();
    until("minimal setup reconnected", || {
        voice.received("session.update").len() >= 2
    })
    .await;
    let second_update = &voice.received("session.update")[1];
    assert!(
        second_update["session"]["audio"]["input"]
            .get("turn_detection")
            .is_none(),
        "reconnect after setting refusal must omit turn_detection: {second_update}"
    );
    assert!(second_update["session"]["audio"]["input"]
        .get("noise_reduction")
        .is_none());
    assert!(second_update["session"].get("reasoning").is_none());
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Two it is.").await;
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());

    // Part B: when even minimal setup is refused, stop retrying immediately and fall back cleanly.
    let voice2 = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::RejectsAnySetting, Duration::from_millis(20)),
        (Service::Talks, Duration::ZERO),
    ])
    .await;
    let phone2 = Phone::new(
        "row2432-minimal-refusal-stops",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice2.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id2, _, conversation2) = phone2.agent_answers().await.unwrap();
    phone2.caller_audio(5);
    until_line(&phone2, &call_id2, "Okay.").await;
    voice2
        .send
        .send(json!({
            "type": "error",
            "error": {
                "type": "invalid_request_error",
                "code": "invalid_value",
                "param": "session.audio.input.turn_detection",
                "message": "Invalid turn_detection"
            }
        }))
        .unwrap();
    let told = heard(&conversation2).await;
    assert!(
        matches!(told, Heard::VoiceChanged(_)),
        "expected immediate fallback when minimal setup is also refused, got {told:?}"
    );
    assert!(!conversation2.is_live());
    assert_eq!(
        voice2.received("session.update").len(),
        2,
        "must try minimal setup once and stop, never loop"
    );
}

#[tokio::test]
async fn row2432_in_flight_agent_answer_reaches_reconnected_voice() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-in-flight-agent-answer",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    // Live voice asks the supervising call agent a question; while the agent is still thinking,
    // the WebSocket drops cleanly (1011) and reconnects.
    voice
        .send
        .send(json!({
            "type": "response.function_call_arguments.done",
            "call_id": "tool-drop-1",
            "name": "ask_chariox_agent",
            "arguments": "{\"prompt\":\"When does the delivery arrive?\"}"
        }))
        .unwrap();
    let asked = heard(&conversation).await;
    assert!(
        matches!(asked, Heard::Question(ref text) if text.contains("When does the delivery arrive?")),
        "expected call agent to hear the question, got {asked:?}"
    );

    // Drop conn 1 while the call agent has not called speak() yet.
    voice
        .send
        .send(json!({ "type": "__close_connection", "code": 1011, "reason": "drop during tool" }))
        .unwrap();
    until("reconnected after drop during ask_chariox_agent", || {
        voice.received("session.update").len() >= 2
    })
    .await;

    // Now the supervising call agent answers via speak(): the dead oneshot must NOT swallow it;
    // it must fall through into guidance and be delivered to the reconnected live voice.
    let (_, spoken_chars) = conversation
        .speak("The delivery arrives at 3 PM.", false)
        .await;
    assert!(spoken_chars > 0);
    until("reconnected voice received delayed agent answer", || {
        voice
            .received("conversation.item.create")
            .iter()
            .any(|frame| frame.to_string().contains("The delivery arrives at 3 PM."))
    })
    .await;
    assert!(conversation.is_live());
}

#[tokio::test]
async fn row2432_late_user_transcript_does_not_double_answer_on_idle_reconnect() {
    let voice = LoopbackVoice::start_each(&[
        (Service::Talks, Duration::ZERO),
        (Service::Talks, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-late-transcript-no-dup",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    // Simulate OpenAI Realtime replying BEFORE asynchronous input transcription finishes.
    voice
        .send
        .send(json!({ "type": "input_audio_buffer.speech_started" }))
        .unwrap();
    voice
        .send
        .send(json!({ "type": "input_audio_buffer.speech_stopped" }))
        .unwrap();
    voice
        .send
        .send(json!({ "type": "response.created" }))
        .unwrap();
    voice
        .send
        .send(json!({
            "type": "response.output_audio.delta",
            "delta": base64::engine::general_purpose::STANDARD.encode(vec![0x10u8; 4800])
        }))
        .unwrap();
    voice
        .send
        .send(json!({ "type": "response.output_audio_transcript.done", "transcript": "Sure, Tuesday at ten." }))
        .unwrap();
    voice.send.send(json!({ "type": "response.done" })).unwrap();
    until_line(&phone, &call_id, "Sure, Tuesday at ten.").await;

    // Now the late async caller transcript arrives for the already-answered turn.
    voice
        .send
        .send(json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": "Can we meet Tuesday at ten?"
        }))
        .unwrap();
    until_line(&phone, &call_id, "Can we meet Tuesday at ten?").await;
    let guidance_before = voice.received("conversation.item.create").len();

    // Idle reconnect (code 1000) must NOT send a duplicate "Answer the caller's last message" prompt.
    voice
        .send
        .send(json!({ "type": "__close_connection", "code": 1000, "reason": "idle refresh" }))
        .unwrap();
    until("reconnected after idle close", || {
        voice.received("session.update").len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let guidance_after = voice.received("conversation.item.create");
    assert!(
        !guidance_after[guidance_before..]
            .iter()
            .any(|frame| frame.to_string().contains("Answer the caller's last message")),
        "late transcript on already-answered turn must not trigger a duplicate answer: {guidance_after:?}"
    );
    assert!(conversation.is_live());
}

#[tokio::test]
async fn row2432_buffered_audio_survives_immediate_setting_refusal_retry() {
    // Conn 1 drops while caller speech is uncommitted -> Conn 2 rejects turn_detection -> Conn 3 (minimal) succeeds
    // and must STILL receive the buffered caller audio.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::RejectsTurnDetection, Duration::from_millis(20)),
        (Service::Talks, Duration::from_millis(20)),
    ])
    .await;
    let phone = Phone::new(
        "row2432-buffered-audio-double-retry",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;

    // Caller speaks -> Conn 1 drops immediately before transcribing (speech stays buffered) ->
    // Conn 2 rejects turn_detection -> Conn 3 (minimal) opens and must STILL replay the buffered audio!
    phone.voice.speech(4);
    until("reconnected on conn 3 with minimal setup", || {
        voice.received("session.update").len() >= 3
    })
    .await;
    // Conn 3 must still receive the buffered audio and answer it!
    until_line(&phone, &call_id, "Two it is.").await;
    assert!(conversation.is_live());
    assert!(
        voice.received("session.update")[2]["session"]["audio"]["input"]
            .get("turn_detection")
            .is_none()
    );
}

#[tokio::test]
async fn row2240_mid_call_outage_keeps_reconnecting_beyond_old_retry_sum_and_recovers() {
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsOnFirstSpeech, Duration::ZERO),
        (Service::Talks, Duration::from_millis(350)),
    ])
    .await;
    let phone = Phone::new(
        "row2240-outage-recovers",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    phone.voice.speech(3);
    until_line(&phone, &call_id, "Two it is.").await;
    assert!(conversation.is_live(), "call must stay on live voice");
    assert!(!conversation.live_voice_stopped());
    let open = phone.service.open_call(&call_id).unwrap();
    assert_eq!(open.audit.voice_mode, CallVoiceMode::Duplex);
    assert_eq!(open.audit.voice_fallback, None);
}

#[tokio::test]
async fn row2240_caller_hangup_during_outage_ends_reconnect_promptly() {
    let voice = LoopbackVoice::start(Service::DropsOnFirstSpeech).await;
    let phone = Phone::new(
        "row2240-hangup-during-outage",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    phone.voice.speech(3);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        conversation.is_live(),
        "must still be reconnecting live, not falling back to cascade"
    );

    let hangup_at = Instant::now();
    phone
        .service
        .hangup(&call_id, talking_person())
        .await
        .unwrap();
    until("call closed promptly after hangup during outage", || {
        phone.service.open_call(&call_id).is_none()
    })
    .await;
    assert!(
        hangup_at.elapsed() < Duration::from_secs(2),
        "hangup during outage took {:?}",
        hangup_at.elapsed()
    );
    assert_eq!(phone.service.live_voice.sessions.active_session_count(), 0);
}

#[test]
fn row2240_hold_phrase_matches_call_language() {
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("en"),
        "One moment, please."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("en-US"),
        "One moment, please."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("es"),
        "Un momento, por favor."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("de-DE"),
        "Einen Moment, bitte."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("fr"),
        "Un instant, s'il vous plaît."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("fi"),
        "Hetki pieni."
    );
    assert_eq!(
        super::live_voice::reconnect_hold_phrase("pt-BR"),
        "Um momento, por favor."
    );
}

#[tokio::test]
async fn row2240_mid_answer_outage_over_2s_plays_local_hold_phrase_once() {
    // Connection #1 transcribes the caller's question and drops before answering; connection #2
    // takes 2.5 s (> 2 s hold cue threshold) so the caller hears "One moment, please." once.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsAfterTranscript, Duration::ZERO),
        (Service::Talks, Duration::from_millis(2_500)),
    ])
    .await;
    let phone = Phone::new(
        "row2240-hold-phrase-once",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    voice.answers_next("Your flight is at seven.", 120);
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Your flight is at seven.").await;

    let hold_count = phone
        .voice
        .spoken()
        .iter()
        .filter(|line| line.as_str() == "One moment, please.")
        .count();
    assert_eq!(
        hold_count,
        1,
        "caller must hear local hold phrase exactly once during a >2 s mid-answer outage: {:?}",
        phone.voice.spoken()
    );
    assert!(conversation.is_live());
    assert!(!conversation.live_voice_stopped());
}

#[tokio::test]
async fn row2240_short_outage_under_2s_plays_no_hold_phrase() {
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsAfterTranscript, Duration::ZERO),
        (Service::Talks, Duration::from_millis(200)),
    ])
    .await;
    let phone = Phone::new(
        "row2240-no-hold-short",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    voice.answers_next("Your flight is at seven.", 120);
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Your flight is at seven.").await;

    assert!(
        phone
            .voice
            .spoken()
            .iter()
            .all(|line| line.as_str() != "One moment, please."),
        "brief <2 s reconnect must not play a hold phrase: {:?}",
        phone.voice.spoken()
    );
    assert!(conversation.is_live());
}

#[tokio::test]
async fn row2240_hold_phrase_finishes_before_reconnected_reply_starts() {
    use super::agent_loop::CallAudioSink;
    use super::voice_fixture::SENTENCE_BYTES;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FinishTrackingSink {
        bytes: AtomicUsize,
        finishes: Mutex<Vec<usize>>,
    }
    impl CallAudioSink for FinishTrackingSink {
        fn write_16khz_pcm(&self, pcm: &[u8]) -> Result<(), DaemonError> {
            self.bytes.fetch_add(pcm.len(), Ordering::SeqCst);
            Ok(())
        }
        fn stop_playback(&self) -> Result<(), DaemonError> {
            Ok(())
        }
        fn finish_turn_playback(&self) -> Result<(), DaemonError> {
            self.finishes
                .lock()
                .unwrap()
                .push(self.bytes.load(Ordering::SeqCst));
            Ok(())
        }
    }

    // Connection #1 drops after transcript; connection #2 reconnects at 2.12 s so the 400 ms local
    // hold phrase ("One moment, please.") is mid-playback when the live reply arrives.
    let voice = LoopbackVoice::start_each(&[
        (Service::DropsAfterTranscript, Duration::ZERO),
        (Service::Talks, Duration::from_millis(2_120)),
    ])
    .await;
    let phone = Phone::new(
        "row2240-hold-finishes-before-reply",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let sink = Arc::new(FinishTrackingSink {
        bytes: AtomicUsize::new(0),
        finishes: Mutex::new(Vec::new()),
    });
    phone.voice.set_sink_override(sink.clone());

    let (call_id, _, conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    until("initial greeting playback finished", || {
        !sink.finishes.lock().unwrap().is_empty()
    })
    .await;
    let bytes_after_greeting = sink.finishes.lock().unwrap()[0];
    tokio::time::sleep(Duration::from_millis(60)).await;

    voice.answers_next("Your flight is at seven.", 200);
    phone.voice.speech(3);
    until_line(&phone, &call_id, "Your flight is at seven.").await;
    until("hold phrase and reconnected reply both finished", || {
        sink.finishes.lock().unwrap().len() >= 3
    })
    .await;

    let finishes = sink.finishes.lock().unwrap().clone();
    let hold_bytes = finishes[1] - bytes_after_greeting;
    assert_eq!(
        hold_bytes, SENTENCE_BYTES,
        "hold phrase must finish whole ({SENTENCE_BYTES} bytes) with zero reply audio interleaved before its finish: finishes={finishes:?}"
    );
    assert!(
        finishes[2] > finishes[1],
        "reconnected live reply must play after the hold phrase completes: finishes={finishes:?}"
    );
    assert!(conversation.is_live());
}

#[tokio::test]
async fn row2240_mute_during_hold_phrase_clears_remainder_and_does_not_replay_on_unmute() {
    use super::voice_fixture::SENTENCE_BYTES;

    let voice = LoopbackVoice::start_each(&[
        (Service::DropsAfterTranscript, Duration::ZERO),
        (Service::Silent, Duration::from_millis(4_500)),
    ])
    .await;
    let phone = Phone::new(
        "row2240-mute-clears-hold",
        Keys {
            saved: vec!["openai"],
            locked: false,
        },
        &voice.url,
        LiveVoiceSettings::default(),
    )
    .await;
    let (call_id, _, _conversation) = phone.agent_answers().await.unwrap();
    phone.caller_audio(5);
    until_line(&phone, &call_id, "Okay.").await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let bytes_before_hold = phone.voice.sink.total_bytes_written();

    phone.voice.speech(3);
    until("hold phrase started playing on the line", || {
        phone.voice.sink.total_bytes_written() > bytes_before_hold
    })
    .await;
    assert!(
        phone.voice.sink.total_bytes_written() - bytes_before_hold < SENTENCE_BYTES,
        "test must mute mid-hold-phrase before all {SENTENCE_BYTES} bytes drain"
    );

    // Mute mid-hold-phrase -> remaining hold audio must be discarded, not saved for unmute.
    phone
        .service
        .set_audio_route(&call_id, true, false)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let bytes_when_muted = phone.voice.sink.total_bytes_written();

    // Unmute -> zero stale tail of the hold phrase may play.
    phone
        .service
        .set_audio_route(&call_id, false, false)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        phone.voice.sink.total_bytes_written(),
        bytes_when_muted,
        "muting mid-hold-phrase must discard the remainder so unmuting never replays a stale tail"
    );
}
