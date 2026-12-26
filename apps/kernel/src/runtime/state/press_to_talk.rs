//! Row 1409: listens after a double press of the phone's power key and shows what it hears on the lock screen.
use std::sync::Arc;

use super::KernelRuntimeState;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::device::TalkStopSource;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::local::{LockTalk, LockTalkState};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::future::Future as _;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::time::{Duration, Instant};

/// Wraps an `AsyncRead` audio stream so a button tap while listening can close the recorder
/// immediately with EOF (`Ok(0)`), causing `voice::press_to_talk::listen_once` to finalize and
/// transcribe everything spoken so far without waiting for silence.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct FinishableAudio<S> {
    inner: Option<S>,
    finish: Option<tokio::sync::oneshot::Receiver<()>>,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl<S> FinishableAudio<S> {
    pub(super) fn new(inner: S, finish: tokio::sync::oneshot::Receiver<()>) -> Self {
        Self {
            inner: Some(inner),
            finish: Some(finish),
        }
    }

    pub(super) fn closed() -> Self {
        Self {
            inner: None,
            finish: None,
        }
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for FinishableAudio<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(finish) = self.finish.as_mut() {
            if std::pin::Pin::new(finish).poll(cx).is_ready() {
                self.inner = None;
                self.finish = None;
                return std::task::Poll::Ready(Ok(()));
            }
        }
        match self.inner.as_mut() {
            Some(inner) => std::pin::Pin::new(inner).poll_read(cx, buf),
            None => std::task::Poll::Ready(Ok(())),
        }
    }
}

/// Logs one structured line for every way listening or reading ends (event + elapsed_ms only;
/// never words or answers).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) fn log_talk_end(phase: &str, trigger: &str, reason: &str, elapsed: Duration) {
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    crate::logging::info_with_fields(
        "voice.press_to_talk",
        "talk phase ended",
        serde_json::json!({
            "phase": phase,
            "trigger": trigger,
            "reason": reason,
            "elapsed_ms": elapsed_ms,
        }),
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) fn listening_result_reason(state: LockTalkState) -> &'static str {
    match state {
        LockTalkState::Heard => "finished",
        LockTalkState::NothingHeard => "limit",
        _ => "error",
    }
}
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::voice::{
    answer_voice::AnswerVoice,
    replies::{Piece, ReplyText, SentenceSplitter},
};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use tokio::sync::broadcast;

/// A press older than this belongs to the time before this machine's Chariox started.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const FRESH_MS: u64 = 2_000;

/// How long the "Talk is already open." notice stays on screen before clearing itself.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported), not(test)))]
const LIVE_TALK_NOTICE_DURATION: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(all(target_os = "linux", not(chariox_device_unsupported), test))]
const LIVE_TALK_NOTICE_DURATION: std::time::Duration = std::time::Duration::from_millis(120);

/// The agent is told in this turn only so spoken replies stay brief and handle ASR homophones.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const SPOKEN_TURN: &str = "Spoken request from speech-to-text; watch for phonetic mishearings of names and languages \
     (such as 'finish' for 'Finnish' or 'polish' for 'Polish') and keep each recipient's exact spelling from Contacts. \
     Your answer is read aloud: reply in the language the person spoke, in one short plain sentence stating what you \
     did, and do not read back or quote the body of an email or text you sent unless asked.";

/// Spoken turns on the locked phone use the kernel's PIN wait for restricted actions; the agent
/// calls the tool directly and never tells the person "I can't, unlock first".
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const SPOKEN_WHILE_LOCKED: &str = "Spoken on the locked phone from speech-to-text; watch for phonetic mishearings of \
     names and languages (such as 'finish' for 'Finnish' or 'polish' for 'Polish') and keep each recipient's exact \
     spelling from Contacts. Call the App or Chariox tool directly; when an action needs the PIN, the phone asks the \
     person for the PIN and runs it once entered. Never tell the person you cannot do it or ask them to unlock first. \
     Do not send, call, pay or delete for good through a browser, the computer, commands, connectors or scripts. Your \
     answer is read aloud: reply in the language the person spoke, in one short plain sentence, and do not read back \
     or quote a message body unless asked.";

/// As much of an answer as the lock screen shows and one breath of listening takes in.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const SHOWN_CHARS: usize = 600;

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct TalkAgent {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) name: String,
}

/// The agent's answer to one prompt, sentence by sentence while it is written.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
struct Reply {
    session_id: String,
    agent_id: String,
    prompt_id: String,
    pieces: broadcast::Receiver<ReplyText>,
    /// Any durable write may be the end of the turn.
    settled: broadcast::Receiver<crate::durable_state::DurableStateEvent>,
    splitter: SentenceSplitter,
    /// The agent works on this prompt, not on an earlier one any more.
    began: bool,
    ended: bool,
    ready: std::collections::VecDeque<Piece>,
    offline_fallback: Option<&'static str>,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl Reply {
    async fn next_sentence(&mut self, state: &KernelRuntimeState) -> Option<Piece> {
        use broadcast::error::{RecvError, TryRecvError};
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Some(piece);
            }
            if self.ended {
                return None;
            }
            let settled = tokio::select! {
                biased;
                piece = self.pieces.recv() => match piece {
                    Ok(piece) => {
                        self.take(state, &piece);
                        false
                    }
                    Err(RecvError::Lagged(_)) => false,
                    Err(RecvError::Closed) => true,
                },
                _ = self.settled.recv() => {
                    while !matches!(self.settled.try_recv(), Err(TryRecvError::Empty | TryRecvError::Closed)) {}
                    true
                }
            };
            if settled {
                self.end_if_settled(state);
            }
        }
    }

    fn take(&mut self, state: &KernelRuntimeState, piece: &ReplyText) {
        self.began =
            self.began || state.turn_runs(&self.session_id, &self.agent_id, &self.prompt_id);
        if self.began {
            self.ready.extend(self.splitter.pieces(piece));
        }
    }

    fn end_if_settled(&mut self, state: &KernelRuntimeState) {
        use super::voice_runtime::PromptAnswer;
        let whole = match state.completed_prompt_answer(
            &self.session_id,
            &self.agent_id,
            &self.prompt_id,
        ) {
            Ok(PromptAnswer::Pending) => return,
            Ok(PromptAnswer::Answered(text)) => text,
            Ok(PromptAnswer::EndedWithoutAnswer { last_words }) => {
                last_words.unwrap_or_else(|| {
                    self.offline_fallback
                        .unwrap_or("The agent stopped without an answer.")
                        .to_owned()
                })
            }
            Err(_) => "The answer could not be read.".to_owned(),
        };
        self.ended = true;
        while let Ok(piece) = self.pieces.try_recv() {
            self.take(state, &piece);
        }
        if !self.began {
            // It was too quick to be seen at work, or its program writes the answer in one piece at the end.
            self.ready
                .extend(self.splitter.pieces(&ReplyText::chunk(None, whole, false)));
        }
        self.ready.extend(self.splitter.last_pieces());
    }
}

/// Picks a short spoken PIN prompt matching the language of the person's spoken words.
pub fn spoken_pin_prompt_for_text(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    let words: std::collections::HashSet<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    let es_hits = [
        "envía",
        "envia",
        "llama",
        "manda",
        "correo",
        "mensaje",
        "mensajes",
        "dime",
        "abre",
        "busca",
        "cuál",
        "cual",
        "qué",
        "que",
        "para",
        "por",
        "favor",
        "hola",
        "con",
        "mis",
        "mi",
        "último",
        "ultimo",
        "teléfono",
        "telefono",
    ]
    .iter()
    .filter(|w| words.contains(**w))
    .count()
        + usize::from(lower.contains('¿') || lower.contains('¡') || lower.contains('ñ'));
    if es_hits >= 2 {
        return "Introduce tu PIN para continuar.";
    }
    let de_hits = [
        "sende",
        "schick",
        "schicke",
        "ruf",
        "rufe",
        "nachricht",
        "bitte",
        "öffne",
        "suche",
        "meine",
        "mein",
        "und",
        "mit",
        "an",
    ]
    .iter()
    .filter(|w| words.contains(**w))
    .count()
        + usize::from(
            lower.contains('ß')
                || lower.contains('ä')
                || lower.contains('ö')
                || lower.contains('ü'),
        );
    if de_hits >= 2 {
        return "Bitte gib deine PIN ein, um fortzufahren.";
    }
    let fr_hits = [
        "envoie", "appelle", "ouvre", "cherche", "courriel", "bonjour", "merci", "avec", "pour",
        "mes", "mon",
    ]
    .iter()
    .filter(|w| words.contains(**w))
    .count();
    if fr_hits >= 2 {
        return "Entre ton code PIN pour continuer.";
    }
    "Please enter your PIN to continue."
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn is_fresh(pressed_ms: u64) -> bool {
    let age_ms = crate::device_interface::since_boot_ms().map(|now| now.saturating_sub(pressed_ms));
    let fresh = age_ms.is_some_and(|age| age <= FRESH_MS);
    if fresh {
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "the phone was asked to listen",
            serde_json::json!({ "seen_after_ms": age_ms }),
        );
    }
    fresh
}

impl KernelRuntimeState {
    /// The phone stops listening when the key handler takes the press back (one more press, a dark screen), on a
    /// tap, when a call comes, and when the phone is unlocked: outside the lock screen nothing would say that it records.
    /// An answer is still said to its end after the unlock.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn run_press_to_talk(&self) {
        self.keep_speech_loaded();
        // Single microphone owner shared across double-press / Talk and "Hey phone" so the two
        // listeners never open competing pw-record streams or clobber lock-screen talk state.
        let mic_owner = tokio::sync::Mutex::new(());
        tokio::join!(
            self.listen_to_presses(&mic_owner),
            self.listen_for_hey_phone(&mic_owner),
            self.load_speech_while_locked()
        );
    }

    /// So that the first question does not wait for a model either.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn load_speech_while_locked(&self) {
        let device = self.device_services();
        let calls = &self.owned.calls;
        let on_call = || calls.call_open();
        crate::speech_rest::load_while_locked(
            device.subscribe_lock_changes(),
            || device.speech_rest(on_call()),
            || {
                // Without a PIN the phone answers everybody, and no voice is checked.
                let check = calls
                    .owner_voice()
                    .filter(|_| device.is_pin_configured())
                    .and_then(|voice| voice.check_for_microphone(&self.kernel_owner_user_id()));
                let (state, calls) = (self.device_services_arc(), Arc::downgrade(calls));
                let loads = self.load_speech(check, move || {
                    let on_call = calls.upgrade().is_some_and(|calls| calls.call_open());
                    state.is_locked()
                        && state.speech_rest(on_call) == crate::speech_rest::Rest::Kept
                });
                async { loads.await.unwrap_or(true) }
            },
            // A call needs it now.
            || {
                if !on_call() {
                    self.owned.dictation.stop_loading();
                }
            },
        )
        .await;
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_to_presses(&self, mic_owner: &tokio::sync::Mutex<()>) {
        let device = self.device_services();
        let mut presses = device.subscribe_talk_press();
        loop {
            let pressed = *presses.borrow_and_update();
            if let Some(pressed_ms) = pressed {
                let owner = self.kernel_owner_user_id();
                if is_fresh(pressed_ms) && !self.owned.calls.call_open() {
                    if self.voice_conversations().has_live_conversation(&owner) {
                        device.clear_talk_press_if(pressed_ms);
                        let _ = *presses.borrow_and_update();
                        device.show_talk(Some(LockTalk {
                            answer: "Talk is already open.".to_owned(),
                            ..LockTalk::new(LockTalkState::Failed)
                        }));
                        let mut re_pressed = false;
                        tokio::select! {
                            biased;
                            changed = presses.changed() => {
                                if changed.is_err() {
                                    return;
                                }
                                re_pressed = presses.borrow().is_some();
                            }
                            () = self.call_opens() => {}
                            () = tokio::time::sleep(LIVE_TALK_NOTICE_DURATION) => {}
                        }
                        device.show_talk(None);
                        if re_pressed {
                            continue;
                        }
                        if presses.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    // Row 2429: the kernel decides whether the phone was unlocked at press 1,
                    // never the page.
                    let started_unlocked = !device.is_locked();
                    let trigger = if started_unlocked {
                        "double_press_unlocked"
                    } else {
                        "double_press"
                    };
                    let turn_started = Instant::now();
                    let read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
                    let mut interrupted_by_press_change = false;
                    tokio::select! {
                        biased;
                        // Only a NEW press replaces this turn; clearing talk_press to None is
                        // handled inside talk_* via talk_stop_event so a button tap while
                        // listening can finish & transcribe words so far instead of aborting.
                        changed = presses.wait_for(|next| next.is_some() && *next != Some(pressed_ms)) => {
                            if changed.is_err() {
                                return;
                            }
                            log_talk_end("listening", trigger, "new_press", turn_started.elapsed());
                            interrupted_by_press_change = true;
                        }
                        () = self.call_opens() => {
                            log_talk_end("listening", trigger, "call", turn_started.elapsed());
                        }
                        () = async {
                            if started_unlocked {
                                self.talk_while_unlocked(mic_owner, read_aloud_pause).await;
                            } else {
                                self.talk_on_lock_screen(mic_owner, read_aloud_pause).await;
                            }
                        } => {}
                    }
                    if interrupted_by_press_change {
                        device.clear_talk_press_if(pressed_ms);
                        continue;
                    }
                }
                // Clear the handled, ignored, or call/unlock-cancelled press (only if still the
                // same timestamp) so an old talk_press never remains Some(...) blocking Hey phone.
                device.clear_talk_press_if(pressed_ms);
            }
            device.show_talk(None);
            if presses.changed().await.is_err() {
                return;
            }
        }
    }

    /// Loading takes longer than the question. Who talks to the locked phone finds the models loaded.
    fn keep_speech_loaded(&self) {
        let owned = &self.owned;
        let rule = || {
            // The calls own the models that ask.
            let (device, calls) = (Arc::clone(&owned.device), Arc::downgrade(&owned.calls));
            move || {
                let on_call = calls.upgrade().is_some_and(|calls| calls.call_open());
                device.speech_rest(on_call)
            }
        };
        owned.dictation.rest().follow(rule());
        owned.voice.rest().follow(rule());
        if let Some(voice) = owned.calls.owner_voice() {
            voice.rest().follow(rule());
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn call_opens(&self) {
        let calls = &self.owned.calls;
        loop {
            let seen = calls.changes().sequence();
            if calls.call_open() {
                return;
            }
            calls.changes().wait_for_change_after(seen).await;
        }
    }

    /// Ends once the phone is unlocked and nothing is left to say.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn talk_on_lock_screen(
        &self,
        mic_owner: &tokio::sync::Mutex<()>,
        read_aloud_pause: crate::voice::conversation::ReadAloudPause,
    ) {
        let device = self.device_services();
        device.lock_to_talk().await;
        let mut talk_stops = device.subscribe_talk_stop_event();
        let _ = *talk_stops.borrow_and_update();
        let wait_notice_dismiss =
            async |talk_stops: &mut tokio::sync::watch::Receiver<(u64, TalkStopSource)>| {
                let mut locked = device.subscribe_lock_changes();
                tokio::select! {
                    _ = locked.wait_for(|locked| !locked) => {}
                    _ = talk_stops.changed() => {}
                }
                device.show_talk(None);
            };
        if !device.talks_while_locked() {
            device.show_talk(Some(LockTalk::new(LockTalkState::TurnedOff)));
            return wait_notice_dismiss(&mut talk_stops).await;
        }
        let owner = self.kernel_owner_user_id();
        let Some(agent) = self.talk_agent(&owner) else {
            device.show_talk(Some(LockTalk::new(LockTalkState::NoAgent)));
            return wait_notice_dismiss(&mut talk_stops).await;
        };
        // Behind a PIN the phone answers its owner only. Without one, a swipe opens it for anybody.
        let voice = if device.is_pin_configured() {
            let calls = &self.owned.calls;
            let Some(voice) = calls
                .owner_voice()
                .and_then(|voice| voice.check_for_microphone(&owner))
            else {
                device.show_talk(Some(LockTalk::new(LockTalkState::VoiceNotRecorded)));
                return wait_notice_dismiss(&mut talk_stops).await;
            };
            Some(voice)
        } else {
            None
        };
        // An Assistant's program starts while the person still talks, so that the first question does not wait for it. An
        // ordinary agent's starts with the question.
        self.spawn_assistant_provider_prewarm(&agent.session_id, &agent.agent_id);
        let listen_started = Instant::now();
        let finish_flag = Arc::new(AtomicBool::new(false));
        let finish_slot: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let mut unlocked_rx = device.subscribe_lock_changes();
        let listen = async {
            let _mic_guard = mic_owner.lock().await;
            self.listen_on_lock_screen(
                &agent.name,
                voice,
                Arc::clone(&finish_flag),
                Arc::clone(&finish_slot),
            )
            .await
        };
        tokio::pin!(listen);
        let (heard, stt_offline) = loop {
            tokio::select! {
                biased;
                changed = unlocked_rx.wait_for(|locked| !locked) => {
                    if changed.is_ok() {
                        log_talk_end("listening", "double_press", "unlock", listen_started.elapsed());
                    }
                    device.show_talk(None);
                    return;
                }
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let source = talk_stops.borrow_and_update().1;
                    let can_finish = source == TalkStopSource::Button
                        && !finish_flag.load(Ordering::SeqCst)
                        && device.talk().is_none_or(|t| t.state == LockTalkState::Listening);
                    if can_finish {
                        finish_flag.store(true, Ordering::SeqCst);
                        if let Some(tx) = finish_slot
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                        {
                            let _ = tx.send(());
                        }
                        log_talk_end("listening", "double_press", "button", listen_started.elapsed());
                        continue;
                    }
                    log_talk_end("listening", "double_press", source.as_str(), listen_started.elapsed());
                    device.show_talk(None);
                    return;
                }
                heard = &mut listen => break heard,
            }
        };
        let finished_by_button = finish_flag.load(Ordering::SeqCst);
        if !finished_by_button {
            log_talk_end(
                "listening",
                "double_press",
                listening_result_reason(heard.state),
                listen_started.elapsed(),
            );
        }
        if finished_by_button
            && matches!(
                heard.state,
                LockTalkState::NoMicrophone | LockTalkState::NothingHeard
            )
        {
            device.show_talk(None);
            drop(read_aloud_pause);
            return;
        }
        if heard.state == LockTalkState::Heard {
            let reading_started = Instant::now();
            let answer = self.answer_aloud(&owner, &agent, heard.words.clone(), stt_offline);
            tokio::pin!(answer);
            let mut clear_on_unlock = device.subscribe_lock_changes();
            let mut cleared = false;
            loop {
                tokio::select! {
                    biased;
                    changed = talk_stops.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let source = talk_stops.borrow_and_update().1;
                        log_talk_end("reading", "double_press", source.as_str(), reading_started.elapsed());
                        device.show_talk(None);
                        drop(read_aloud_pause);
                        return;
                    }
                    changed = clear_on_unlock.wait_for(|is_locked| !*is_locked), if !cleared => {
                        if changed.is_err() {
                            return;
                        }
                        device.show_talk(None);
                        cleared = true;
                    }
                    () = &mut answer => {
                        log_talk_end("reading", "double_press", "finished", reading_started.elapsed());
                        break;
                    }
                }
            }
            drop(read_aloud_pause);
            if !cleared && device.is_locked() {
                wait_notice_dismiss(&mut talk_stops).await;
            } else {
                device.show_talk(None);
            }
        } else if heard.state == LockTalkState::Failed && stt_offline {
            let reading_started = Instant::now();
            let lang = self.owned.voice.local_voice_language(&owner);
            let fallback = crate::voice::press_to_talk::offline_spoken_reply(&lang);
            let speak = self.speak_locked_line(
                &owner,
                &agent,
                &heard.words,
                LockTalkState::Failed,
                fallback,
            );
            tokio::select! {
                changed = talk_stops.changed() => {
                    if changed.is_ok() {
                        let source = talk_stops.borrow_and_update().1;
                        log_talk_end("reading", "double_press", source.as_str(), reading_started.elapsed());
                    }
                    device.show_talk(None);
                    drop(read_aloud_pause);
                    return;
                }
                () = speak => {
                    log_talk_end("reading", "double_press", "finished", reading_started.elapsed());
                }
            }
            drop(read_aloud_pause);
            wait_notice_dismiss(&mut talk_stops).await;
        } else {
            device.show_talk(Some(heard));
            drop(read_aloud_pause);
            wait_notice_dismiss(&mut talk_stops).await;
        }
    }

    /// Row 2429: double press on an unlocked phone talks to the focused agent without locking it.
    /// If the phone locks in between (timer, PIN), locked rules hold again immediately.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn talk_while_unlocked(
        &self,
        mic_owner: &tokio::sync::Mutex<()>,
        read_aloud_pause: crate::voice::conversation::ReadAloudPause,
    ) {
        let device = self.device_services();
        let mut talk_stops = device.subscribe_talk_stop_event();
        let _ = *talk_stops.borrow_and_update();
        let locked_in_between = async {
            let mut locked = device.subscribe_lock_changes();
            let _ = locked.wait_for(|locked| *locked).await;
        };
        let mut locked_in_between = std::pin::pin!(locked_in_between);
        let owner = self.kernel_owner_user_id();
        let Some(agent) = self.talk_agent(&owner) else {
            device.show_talk(Some(LockTalk::new(LockTalkState::NoAgent)));
            tokio::select! {
                () = &mut locked_in_between => {}
                _ = talk_stops.changed() => {}
            }
            device.show_talk(None);
            return;
        };
        self.spawn_assistant_provider_prewarm(&agent.session_id, &agent.agent_id);
        let listen_started = Instant::now();
        let finish_flag = Arc::new(AtomicBool::new(false));
        let finish_slot: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            Arc::new(std::sync::Mutex::new(None));
        // No owner-voice gate while unlocked; if the phone locks before the person finishes
        // speaking, stop listening immediately so unverified speech never runs under locked rules.
        let listen = async {
            let _mic_guard = mic_owner.lock().await;
            self.listen_while_unlocked(
                &agent.name,
                Arc::clone(&finish_flag),
                Arc::clone(&finish_slot),
            )
            .await
        };
        tokio::pin!(listen);
        let (heard, stt_offline) = loop {
            tokio::select! {
                biased;
                () = &mut locked_in_between => {
                    log_talk_end("listening", "double_press_unlocked", "lock", listen_started.elapsed());
                    device.show_talk(None);
                    return;
                }
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let source = talk_stops.borrow_and_update().1;
                    let can_finish = source == TalkStopSource::Button
                        && !finish_flag.load(Ordering::SeqCst)
                        && device.talk().is_none_or(|t| t.state == LockTalkState::Listening);
                    if can_finish {
                        finish_flag.store(true, Ordering::SeqCst);
                        if let Some(tx) = finish_slot
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                        {
                            let _ = tx.send(());
                        }
                        log_talk_end("listening", "double_press_unlocked", "button", listen_started.elapsed());
                        continue;
                    }
                    log_talk_end("listening", "double_press_unlocked", source.as_str(), listen_started.elapsed());
                    device.show_talk(None);
                    return;
                }
                heard = &mut listen => break heard,
            }
        };
        let finished_by_button = finish_flag.load(Ordering::SeqCst);
        if !finished_by_button {
            log_talk_end(
                "listening",
                "double_press_unlocked",
                listening_result_reason(heard.state),
                listen_started.elapsed(),
            );
        }
        if device.is_locked() {
            device.show_talk(None);
            return;
        }
        if finished_by_button
            && matches!(
                heard.state,
                LockTalkState::NoMicrophone | LockTalkState::NothingHeard
            )
        {
            device.show_talk(None);
            drop(read_aloud_pause);
            return;
        }
        let reading_started = Instant::now();
        let answered = async {
            if heard.state == LockTalkState::Heard {
                self.answer_while_unlocked(&owner, &agent, heard.words.clone(), stt_offline)
                    .await;
            } else if heard.state == LockTalkState::Failed && stt_offline {
                let lang = self.owned.voice.local_voice_language(&owner);
                let fallback = crate::voice::press_to_talk::offline_spoken_reply(&lang);
                self.speak_unlocked_line(
                    &owner,
                    &agent,
                    &heard.words,
                    LockTalkState::Failed,
                    fallback,
                )
                .await;
            } else {
                device.show_talk(Some(heard));
            }
        };
        tokio::select! {
            biased;
            () = &mut locked_in_between => {
                log_talk_end("reading", "double_press_unlocked", "lock", reading_started.elapsed());
                device.show_talk(None);
                return;
            }
            changed = talk_stops.changed() => {
                if changed.is_ok() {
                    let source = talk_stops.borrow_and_update().1;
                    log_talk_end("reading", "double_press_unlocked", source.as_str(), reading_started.elapsed());
                }
                device.show_talk(None);
                drop(read_aloud_pause);
                return;
            }
            () = answered => {
                log_talk_end("reading", "double_press_unlocked", "finished", reading_started.elapsed());
            }
        }
        drop(read_aloud_pause);
        // Keep the answer visible until the person ends it on the power key or taps Close,
        // or until the phone locks.
        tokio::select! {
            () = &mut locked_in_between => {}
            _ = talk_stops.changed() => {}
        }
        device.show_talk(None);
    }

    /// Row 2429 + #4318: unlocked speech capture with single audio retry, showing Listening only
    /// once audio really arrives, leaving locked `listen_on_lock_screen` untouched.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_while_unlocked(
        &self,
        agent: &str,
        finish_flag: Arc<AtomicBool>,
        finish_slot: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    ) -> (LockTalk, bool) {
        use crate::voice::press_to_talk::{listen_with_retry, record};
        let device = self.device_services();
        // Clear any earlier press notice so a new double press starts afresh and only shows Listening once audio arrives.
        device.show_talk(None);
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return (named(LockTalk::new(LockTalkState::NoSpeechModel)), false);
        }
        let Some((recorder_tool, runtime_dir)) = device.sound_tool("pw-record") else {
            return (named(LockTalk::new(LockTalkState::NoMicrophone)), false);
        };
        let transcriber: Arc<dyn crate::calls::CallTranscriber> =
            Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                dictation,
                &self.kernel_owner_user_id(),
            ));
        let unlocked = self.device_services_arc();
        self.load_speech(None, move || !unlocked.is_locked());
        let show = |talk| {
            if !device.is_locked() {
                device.show_talk(Some(named(talk)));
            }
        };
        let open = || {
            if finish_flag.load(Ordering::SeqCst) {
                return Ok(FinishableAudio::closed());
            }
            let rec = record(&recorder_tool, &runtime_dir)?;
            let (tx, rx) = tokio::sync::oneshot::channel();
            *finish_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            if finish_flag.load(Ordering::SeqCst) {
                if let Some(tx) = finish_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
            }
            Ok(FinishableAudio::new(rec, rx))
        };
        let heard = named(listen_with_retry(open, Arc::clone(&transcriber), None, show).await);
        (heard, transcriber.remote_network_failed())
    }

    /// Row 2429 + #4297: unlocked answer streaming and playback, leaving locked `answer_aloud` untouched.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn answer_while_unlocked(
        &self,
        owner: &str,
        agent: &TalkAgent,
        words: String,
        stt_offline: bool,
    ) {
        use crate::voice::press_to_talk::{
            ask_error_spoken_line, collect_spoken_answer, offline_spoken_reply, SpokenSentenceFeed,
            OFFLINE_FIRST_SENTENCE_WAIT,
        };
        struct ReplyFeed<'a> {
            reply: &'a mut Reply,
            state: &'a KernelRuntimeState,
        }
        impl SpokenSentenceFeed for ReplyFeed<'_> {
            fn next_sentence(
                &mut self,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Piece>> + Send + '_>>
            {
                Box::pin(self.reply.next_sentence(self.state))
            }
        }
        let device = self.device_services();
        let show = |state, answer: &str| {
            if !device.is_locked() {
                device.show_talk(Some(LockTalk {
                    words: words.clone(),
                    agent: agent.name.clone(),
                    answer: answer.to_owned(),
                    ..LockTalk::new(state)
                }));
            }
        };
        let lang = self.owned.voice.local_voice_language(owner);
        let fallback = offline_spoken_reply(&lang);
        show(LockTalkState::Thinking, "");
        let asked = std::time::Instant::now();
        let mut reply = self.follow_reply(agent, stt_offline.then_some(fallback));
        reply.prompt_id = match self.ask_spoken(owner, agent, &words).await {
            Ok(prompt_id) => prompt_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "the agent did not take what was said to the unlocked phone",
                    serde_json::json!({ "error": error.to_string() }),
                );
                if let Some(spoken) = ask_error_spoken_line(stt_offline, &lang) {
                    self.speak_unlocked_line(owner, agent, &words, LockTalkState::Failed, spoken)
                        .await;
                } else {
                    show(LockTalkState::Failed, "");
                }
                return;
            }
        };
        let offline_fallback = stt_offline.then_some((OFFLINE_FIRST_SENTENCE_WAIT, fallback));
        let initial_voice = if stt_offline {
            AnswerVoice::local_only()
        } else {
            AnswerVoice::default()
        };
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let write = async {
            let mut feed = ReplyFeed {
                reply: &mut reply,
                state: self,
            };
            let (answer, _) = collect_spoken_answer(
                &mut feed,
                offline_fallback,
                SHOWN_CHARS,
                |spoken, so_far| {
                    show(LockTalkState::Answering, so_far);
                    let _ = sentences.send(spoken);
                },
            )
            .await;
            drop(sentences);
            answer
        };
        let (answer, voice) = tokio::join!(
            write,
            self.say_sentences(owner, to_say, asked, initial_voice)
        );
        show(LockTalkState::Answered, &answer);
        self.tell_own_voice(owner, agent, &voice);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn speak_unlocked_line(
        &self,
        owner: &str,
        agent: &TalkAgent,
        words: &str,
        final_state: LockTalkState,
        line: &str,
    ) {
        let device = self.device_services();
        let show = |state| {
            if !device.is_locked() {
                device.show_talk(Some(LockTalk {
                    words: words.to_owned(),
                    agent: agent.name.clone(),
                    answer: line.to_owned(),
                    ..LockTalk::new(state)
                }));
            }
        };
        show(LockTalkState::Answering);
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let _ = sentences.send(line.to_owned());
        drop(sentences);
        let _ = self
            .say_sentences(
                owner,
                to_say,
                std::time::Instant::now(),
                AnswerVoice::local_only(),
            )
            .await;
        show(final_state);
    }

    /// The agent on the phone's screen, and otherwise the default Assistant.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) fn talk_agent(&self, owner: &str) -> Option<TalkAgent> {
        let on_screen = self.device_services().talk_to().and_then(|agent| {
            let (session_id, _, _) = self
                .resolve_app_prompt_target(owner, &agent.agent_id, Some(&agent.session_id))
                .ok()?;
            let session = self.session_with_agents(&session_id).ok()?;
            let name = match session.assistant() {
                Some(assistant) => assistant.name.clone(),
                None => session.agent_display_name(&agent.agent_id)?,
            };
            Some(TalkAgent {
                session_id,
                agent_id: agent.agent_id,
                name,
            })
        });
        on_screen.or_else(|| {
            let assistant = self.default_assistant(owner)?;
            Some(TalkAgent {
                session_id: assistant.thread.session_id,
                agent_id: assistant.thread.agent_id,
                name: assistant.name,
            })
        })
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_on_lock_screen(
        &self,
        agent: &str,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        finish_flag: Arc<AtomicBool>,
        finish_slot: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    ) -> (LockTalk, bool) {
        use crate::voice::press_to_talk::{listen_with_retry, record};
        let device = self.device_services();
        // Clear any earlier press notice so a new double press starts afresh and only shows Listening once audio arrives.
        device.show_talk(None);
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return (named(LockTalk::new(LockTalkState::NoSpeechModel)), false);
        }
        let Some((recorder_tool, runtime_dir)) = device.sound_tool("pw-record") else {
            return (named(LockTalk::new(LockTalkState::NoMicrophone)), false);
        };
        let transcriber: Arc<dyn crate::calls::CallTranscriber> =
            Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                dictation,
                &self.kernel_owner_user_id(),
            ));
        // Most often they are loaded already.
        let locked = self.device_services_arc();
        self.load_speech(voice.clone(), move || locked.is_locked());
        let show = |talk| device.show_talk(Some(named(talk)));
        let open = || {
            if finish_flag.load(Ordering::SeqCst) {
                return Ok(FinishableAudio::closed());
            }
            let rec = record(&recorder_tool, &runtime_dir)?;
            let (tx, rx) = tokio::sync::oneshot::channel();
            *finish_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            if finish_flag.load(Ordering::SeqCst) {
                if let Some(tx) = finish_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
            }
            Ok(FinishableAudio::new(rec, rx))
        };
        let heard = named(listen_with_retry(open, Arc::clone(&transcriber), voice, show).await);
        (heard, transcriber.remote_network_failed())
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn listen_on_lock_screen_from<S: tokio::io::AsyncRead + Unpin>(
        &self,
        agent: &str,
        recorder: S,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        initial_noise_floor_dbfs: Option<f32>,
    ) -> (LockTalk, bool) {
        use crate::voice::press_to_talk::listen_with_noise_floor;
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return (named(LockTalk::new(LockTalkState::NoSpeechModel)), false);
        }
        let transcriber: Arc<dyn crate::calls::CallTranscriber> =
            Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                dictation,
                &self.kernel_owner_user_id(),
            ));
        // Most often they are loaded already.
        let locked = self.device_services_arc();
        self.load_speech(voice.clone(), move || locked.is_locked());
        let show = |talk| device.show_talk(Some(named(talk)));
        let heard = named(
            listen_with_noise_floor(
                recorder,
                Arc::clone(&transcriber),
                voice,
                initial_noise_floor_dbfs,
                show,
            )
            .await,
        );
        (heard, transcriber.remote_network_failed())
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn load_speech(
        &self,
        check: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        wanted: impl Fn() -> bool + Send + 'static,
    ) -> tokio::task::JoinHandle<bool> {
        let (dictation, voice) = (self.dictation_service(), Arc::clone(&self.owned.voice));
        let owner = self.kernel_owner_user_id();
        tokio::task::spawn_blocking(move || {
            crate::speech_rest::load_in_order(
                wanted,
                || {
                    if dictation.uses_parakeet() {
                        dictation.warm_for_call();
                    }
                },
                || {
                    if let Some(check) = check {
                        check.prepare();
                    }
                },
                || voice.prepare_to_speak(&owner),
            )
        })
    }

    /// Gives the words to the agent as the person's own turn, shows the answer on the lock screen and says it, both
    /// sentence by sentence while the agent writes. When offline or the agent cannot answer in time, speaks a short
    /// localized notice aloud via the phone's own voice so the person never gets silence.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn answer_aloud(
        &self,
        owner: &str,
        agent: &TalkAgent,
        words: String,
        stt_offline: bool,
    ) {
        use crate::voice::press_to_talk::{
            ask_error_spoken_line, collect_spoken_answer, offline_spoken_reply, SpokenSentenceFeed,
            OFFLINE_FIRST_SENTENCE_WAIT,
        };
        struct ReplyFeed<'a> {
            reply: &'a mut Reply,
            state: &'a KernelRuntimeState,
        }
        impl SpokenSentenceFeed for ReplyFeed<'_> {
            fn next_sentence(
                &mut self,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Piece>> + Send + '_>>
            {
                Box::pin(self.reply.next_sentence(self.state))
            }
        }
        let device = self.device_services();
        let show = |state, answer: &str| {
            // After the unlock the agent's own window shows it.
            if device.is_locked() {
                device.show_talk(Some(LockTalk {
                    words: words.clone(),
                    agent: agent.name.clone(),
                    answer: answer.to_owned(),
                    ..LockTalk::new(state)
                }));
            }
        };
        let lang = self.owned.voice.local_voice_language(owner);
        let fallback = offline_spoken_reply(&lang);
        show(LockTalkState::Thinking, "");
        let asked = std::time::Instant::now();
        // Followed from before the prompt, so that nothing of a quick answer is missed.
        let mut reply = self.follow_reply(agent, stt_offline.then_some(fallback));
        reply.prompt_id = match self.ask_spoken(owner, agent, &words).await {
            Ok(prompt_id) => prompt_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "the agent did not take what was said to the locked phone",
                    serde_json::json!({ "error": error.to_string() }),
                );
                if let Some(spoken) = ask_error_spoken_line(stt_offline, &lang) {
                    self.speak_locked_line(owner, agent, &words, LockTalkState::Failed, spoken)
                        .await;
                } else {
                    show(LockTalkState::Failed, "");
                }
                return;
            }
        };
        let offline_fallback = stt_offline.then_some((OFFLINE_FIRST_SENTENCE_WAIT, fallback));
        let initial_voice = if stt_offline {
            AnswerVoice::local_only()
        } else {
            AnswerVoice::default()
        };
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let write = async {
            let mut feed = ReplyFeed {
                reply: &mut reply,
                state: self,
            };
            let (answer, _) = collect_spoken_answer(
                &mut feed,
                offline_fallback,
                SHOWN_CHARS,
                |spoken, so_far| {
                    show(LockTalkState::Answering, so_far);
                    // Nobody says it when there is no voice; it is on the screen all the same.
                    let _ = sentences.send(spoken);
                },
            )
            .await;
            drop(sentences);
            answer
        };
        let (answer, voice) = tokio::join!(
            write,
            self.say_sentences(owner, to_say, asked, initial_voice)
        );
        show(LockTalkState::Answered, &answer);
        self.tell_own_voice(owner, agent, &voice);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn speak_locked_line(
        &self,
        owner: &str,
        agent: &TalkAgent,
        words: &str,
        final_state: LockTalkState,
        line: &str,
    ) {
        let device = self.device_services();
        let show = |state| {
            if device.is_locked() {
                device.show_talk(Some(LockTalk {
                    words: words.to_owned(),
                    agent: agent.name.clone(),
                    answer: line.to_owned(),
                    ..LockTalk::new(state)
                }));
            }
        };
        show(LockTalkState::Answering);
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let _ = sentences.send(line.to_owned());
        drop(sentences);
        let _ = self
            .say_sentences(
                owner,
                to_say,
                std::time::Instant::now(),
                AnswerVoice::local_only(),
            )
            .await;
        show(final_state);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(crate) async fn ask_spoken_for_owner(
        &self,
        owner: &str,
        session_id: &str,
        agent_id: &str,
        words: &str,
    ) -> Result<String, crate::error::DaemonError> {
        let (session_id, attachment_id, prompt_id) = self
            .resolve_app_prompt_target(owner, agent_id, Some(session_id))
            .map_err(|(code, message)| crate::voice::refuse(code, message, false))?;
        // With a PIN set, actions on the "not possible without PIN" list pause in place, speak a PIN
        // prompt, open the PIN pad on the lock screen, and run automatically once the PIN is entered.
        // Without a PIN, nothing waits and the agent has full rights.
        let device = self.device_services();
        let guarded = device.is_locked() && device.is_pin_configured();
        if guarded {
            device.spoken_turns().add(&prompt_id);
        } else {
            device.mark_voice_unlocked_turn(&prompt_id);
        }
        let prompt = crate::session::PromptQueueItem::new(
            prompt_id,
            attachment_id,
            agent_id,
            words,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(spoken_turn_hidden_context(guarded));
        self.submit_app_agent_prompt(session_id, prompt).await
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn ask_spoken(
        &self,
        owner: &str,
        agent: &TalkAgent,
        words: &str,
    ) -> Result<String, crate::error::DaemonError> {
        self.ask_spoken_for_owner(owner, &agent.session_id, &agent.agent_id, words)
            .await
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported), test))]
    pub(crate) async fn ask_spoken_for_test(
        &self,
        owner: &str,
        session_id: &str,
        agent_id: &str,
        words: &str,
    ) -> Result<String, crate::error::DaemonError> {
        let agent = TalkAgent {
            session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            name: String::new(),
        };
        self.ask_spoken(owner, &agent, words).await
    }

    /// The person reads in the agent's Room why their chosen voice did not speak.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn tell_own_voice(&self, owner: &str, agent: &TalkAgent, voice: &AnswerVoice) {
        let Some((title, body)) = voice.notice(&self.owned.voice) else {
            return;
        };
        let notice = crate::runtime::person_inbox::PersonNotice {
            title,
            body: Some(body),
            link: None,
            priority: Default::default(),
        };
        let told = self
            .owned
            .session_store
            .get_session(&agent.session_id)
            .and_then(|room| {
                crate::runtime::person_inbox::notify_person(
                    self,
                    &room,
                    &agent.agent_id,
                    owner,
                    notice,
                )
            });
        if let Err(error) = told {
            crate::logging::warn_with_fields(
                "voice.press_to_talk",
                "the notice about the voice was not stored",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }

    /// Picks a short spoken PIN prompt in the language of the active conversation turn.
    pub fn spoken_pin_prompt_for_turn(&self, session_id: &str, agent_id: &str) -> &'static str {
        let prompt_text = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent_snapshot(&session, agent_id)
                    .map(|prompt| prompt.prompt().to_owned())
            })
            .unwrap_or_default();
        spoken_pin_prompt_for_text(&prompt_text)
    }

    /// Best-effort speaks the short PIN prompt aloud on the phone speaker when a held action
    /// asks for the PIN. Silently skips if no speaker or voice service is available.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn speak_pin_prompt_aloud(&self, session_id: &str, agent_id: &str) {
        if self.device_services().sound_tool("pw-play").is_none() {
            return;
        }
        let owner = self.kernel_owner_user_id();
        let sentence = self.spoken_pin_prompt_for_turn(session_id, agent_id);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(sentence.to_owned());
        drop(tx);
        let _ = self
            .say_sentences(
                &owner,
                rx,
                std::time::Instant::now(),
                AnswerVoice::default(),
            )
            .await;
    }

    #[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
    pub(super) async fn speak_pin_prompt_aloud(&self, _session_id: &str, _agent_id: &str) {}

    /// Says each sentence with the person's voice service, or with the phone's own voice when that fails. Without any,
    /// the answer is only shown.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn say_sentences(
        &self,
        owner: &str,
        mut sentences: tokio::sync::mpsc::UnboundedReceiver<String>,
        asked: std::time::Instant,
        mut voice: AnswerVoice,
    ) -> AnswerVoice {
        let mut speaker = None;
        while let Some(sentence) = sentences.recv().await {
            let text_ready = asked.elapsed();
            if let Err(error) = self
                .say_sentence(
                    owner,
                    &sentence,
                    &mut voice,
                    &mut speaker,
                    asked,
                    text_ready,
                )
                .await
            {
                // The failure only: never the words.
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "the answer could not be said on the locked phone",
                    serde_json::json!({ "error": error.to_string() }),
                );
                break;
            }
        }
        if let Some((speaker, _)) = speaker {
            speaker.finish().await;
        }
        voice
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn say_sentence(
        &self,
        owner: &str,
        sentence: &str,
        answer: &mut AnswerVoice,
        speaker: &mut Option<(crate::voice::press_to_talk::Speaker, u32)>,
        asked: std::time::Instant,
        text_ready: std::time::Duration,
    ) -> Result<(), crate::error::DaemonError> {
        use base64::Engine as _;
        let failed = |error: std::io::Error| {
            crate::voice::refuse("voice_playback_failed", &error.to_string(), true)
        };
        let voice = &self.owned.voice;
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        let ready = answer.say(voice, owner, sentence, vault).await?;
        let rate = ready.sample_rate_hz;
        if speaker.as_ref().is_none_or(|(_, known)| *known != rate) {
            if let Some((before, _)) = speaker.take() {
                before.finish().await;
            }
            let (player, runtime_dir) = self
                .device_services()
                .sound_tool("pw-play")
                .ok_or_else(|| failed(std::io::ErrorKind::NotFound.into()))?;
            let new = crate::voice::press_to_talk::Speaker::start(&player, &runtime_dir, rate)
                .map_err(failed)?;
            *speaker = Some((new, rate));
            let ms =
                |time: std::time::Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
            crate::logging::info_with_fields(
                "voice.press_to_talk",
                "the locked phone answers",
                serde_json::json!({
                    "first_sentence_ms": ms(text_ready),
                    "first_sound_ms": ms(asked.elapsed()),
                }),
            );
        }
        let Some((speaker, _)) = speaker.as_mut() else {
            return Ok(());
        };
        let mut offset = 0;
        loop {
            let chunk = voice.read_audio_chunk(owner, &ready.utterance_id, offset)?;
            let sound = base64::engine::general_purpose::STANDARD
                .decode(&chunk.pcm_base64)
                .map_err(|error| failed(std::io::Error::other(error)))?;
            offset += sound.len() as u64;
            speaker.say(&sound).await.map_err(failed)?;
            if chunk.eof {
                return Ok(());
            }
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn follow_reply(&self, agent: &TalkAgent, offline_fallback: Option<&'static str>) -> Reply {
        Reply {
            session_id: agent.session_id.clone(),
            agent_id: agent.agent_id.clone(),
            prompt_id: String::new(),
            pieces: self
                .owned
                .voice
                .replies()
                .listen(&agent.session_id, &agent.agent_id),
            settled: self.owned.durable_state_store.subscribe_appended_events(),
            splitter: SentenceSplitter::starting_early(),
            began: false,
            ended: false,
            ready: Default::default(),
            offline_fallback,
        }
    }

    /// Whether `prompt_id` is the turn the agent works on now.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn turn_runs(&self, session_id: &str, agent_id: &str, prompt_id: &str) -> bool {
        self.owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent_snapshot(&session, agent_id)
            })
            .is_some_and(|prompt| prompt.id() == prompt_id)
    }

    #[cfg(not(all(target_os = "linux", not(chariox_device_unsupported))))]
    pub(super) async fn run_press_to_talk(&self) {
        self.keep_speech_loaded();
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn spoken_turn_hidden_context(guarded: bool) -> &'static str {
    if guarded {
        SPOKEN_WHILE_LOCKED
    } else {
        SPOKEN_TURN
    }
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod tests {
    use super::spoken_turn_hidden_context;

    #[test]
    fn finnish_spoken_turn_hidden_context_guides_unlocked_and_locked_replies() {
        let unlocked = spoken_turn_hidden_context(false);
        assert!(
            !unlocked.is_empty(),
            "unlocked double-press turns must carry spoken-reply guidance"
        );
        assert!(
            unlocked.contains("one short plain sentence"),
            "unlocked spoken turn must ask for one short plain sentence: {unlocked}"
        );
        assert!(
            unlocked.contains("do not read back") || unlocked.contains("Do not read back"),
            "unlocked spoken turn must avoid reading back foreign message bodies unasked: {unlocked}"
        );
        assert!(
            unlocked.contains("phonetic mishearings")
                && unlocked.contains("exact spelling from Contacts"),
            "unlocked spoken turn must guard against ASR language/name mishearings: {unlocked}"
        );

        let locked = spoken_turn_hidden_context(true);
        assert!(locked.contains("locked phone"));
        assert!(locked.contains("one short plain sentence"));
        assert!(locked.contains("do not read back") || locked.contains("Do not read back"));
        assert!(locked.contains("phonetic mishearings"));
    }

    fn runtime_state_for_press_test() -> super::KernelRuntimeState {
        let app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("bootstrap");
        let config_projection = app.config_projection_store();
        let session_store = app.session_state_store();
        let agent_store = app.agents().clone();
        let attachment_store = app.attachments().clone();
        let provider_store = app.providers().clone();
        let provider_process_tracking = app.provider_process_tracking_store();
        let slice_store = app.slices();
        let session_projection = app.session_state_projection_store();
        let provider_run_projection = app.provider_run_projection_store();
        let operational_history_store = app.operational_history_store();
        let durable_state_store = app.durable_state_store();
        let prompt_state_owner = app.prompt_state_owner();
        let active_turns = app.active_turn_store();
        let prompt_activity = app.prompt_activity_store();
        let prompt_workspace_claims = app.prompt_workspace_claim_store();
        let structured_output_records = app.structured_output_record_store();
        let terminal_stream = app.terminal_stream_store();
        let workflow_design_events = app.workflow_design_event_store();
        let metaagent_events = app.metaagent_event_store();
        let workspace_coordinator = app.workspace_coordinator();
        super::KernelRuntimeState::new_with_owned_state(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    #[tokio::test]
    async fn row_2513_stale_talk_press_clears_after_unlock_so_hey_phone_resumes() {
        let state = runtime_state_for_press_test();
        let device = state.device_services_arc();
        let presses = device.subscribe_talk_press();

        // Lock the phone, start listen_to_presses, then trigger a double press while locked.
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Lock,
            ))
            .await
            .unwrap();
        assert!(device.is_locked());

        let state_task = state.clone();
        let runner = tokio::spawn(async move {
            let mic_owner = tokio::sync::Mutex::new(());
            state_task.listen_to_presses(&mic_owner).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Talk { on: true },
            ))
            .await
            .unwrap();
        assert!(
            presses.borrow().is_some(),
            "Talk {{ on: true }} must set talk_press"
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;

        // Unlock the phone: talk_on_lock_screen exits on unlock. Stale talk_press must clear to
        // None so Hey phone is not permanently blocked once the phone locks again.
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Unlock {
                    pin: crate::local::DevicePin::new(""),
                },
            ))
            .await
            .unwrap();

        let cleared = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut rx = device.subscribe_talk_press();
            loop {
                if rx.borrow_and_update().is_none() {
                    return true;
                }
                if rx.changed().await.is_err() {
                    return false;
                }
            }
        })
        .await
        .unwrap_or(false);
        runner.abort();
        assert!(
            cleared,
            "stale talk_press must clear to None after unlock ends the lock-screen press turn"
        );
    }

    #[tokio::test]
    async fn row_2513_clear_talk_press_if_preserves_newer_press_and_does_not_fire_talk_stop() {
        let state = runtime_state_for_press_test();
        let device = state.device_services_arc();
        let presses = device.subscribe_talk_press();
        let stops = device.subscribe_talk_stop();
        let stops_before = *stops.borrow();

        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Talk { on: true },
            ))
            .await
            .unwrap();
        let first_ms = presses.borrow().expect("first press timestamp");

        // Clearing with a mismatched timestamp must NOT clobber the active press.
        device.clear_talk_press_if(first_ms.wrapping_add(1));
        assert_eq!(*presses.borrow(), Some(first_ms));

        // Clearing with the matching timestamp clears to None without bumping talk_stop.
        device.clear_talk_press_if(first_ms);
        assert_eq!(*presses.borrow(), None);
        assert_eq!(
            *stops.borrow(),
            stops_before,
            "clearing a completed/cancelled press must not fire a spurious talk_stop"
        );
    }

    struct DummyTalkInvoker;

    impl crate::voice_capabilities::duplex::AgentToolInvoker for DummyTalkInvoker {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> crate::voice_capabilities::duplex::BoxFuture<
            'a,
            Result<String, crate::error::DaemonError>,
        > {
            Box::pin(async { Ok("ok".to_owned()) })
        }
    }

    async fn wait_talk_state(
        device: &crate::device::DeviceServices,
        what: &str,
        mut predicate: impl FnMut(Option<crate::local::LockTalk>) -> bool,
    ) -> Option<crate::local::LockTalk> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let current = device.talk();
            if predicate(current.clone()) {
                return current;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}; last talk={current:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    }

    async fn trigger_press(device: &crate::device::DeviceServices) {
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Talk { on: true },
            ))
            .await
            .unwrap();
    }

    async fn stop_press(device: &crate::device::DeviceServices) {
        device
            .handle(crate::local::DeviceCommand::Lock(
                crate::local::LockCommand::Talk { on: false },
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn row_2544_double_press_unlocked_and_locked_across_speaker_on_off_live_talk_and_after_call(
    ) {
        use crate::calls::modem::ModemBackend as _;
        use crate::calls::watcher::ModemSignal;
        use crate::local::{
            DeviceCommand, DevicePin, LockCommand, LockTalkState, VoiceConversationFeedEvent,
            VoiceConversationTarget,
        };
        use crate::voice::conversation::{NewConversation, NewReadAloud};

        let state = runtime_state_for_press_test();
        let owner = state.kernel_owner_user_id();
        let device = state.device_services_arc();
        let target = VoiceConversationTarget {
            session_id: "sess-row2544".to_owned(),
            agent_id: "agent-row2544".to_owned(),
        };

        // Enable Talk while locked so locked presses enter talk_on_lock_screen and show a state.
        device
            .handle(DeviceCommand::Lock(LockCommand::SetTalkWhileLocked {
                on: true,
            }))
            .await
            .unwrap();

        let state_task = state.clone();
        let runner = tokio::spawn(async move {
            let mic_owner = tokio::sync::Mutex::new(());
            state_task.listen_to_presses(&mic_owner).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        // --- UNLOCKED (open screen) ---
        assert!(!device.is_locked());

        // 1. Unlocked + speaker ON (ReadAloud open): press MUST listen (not dropped), stop
        // playback on the read-aloud feed, and keep the ReadAloud session open.
        let read_aloud = state
            .voice_conversations()
            .start_read_aloud(NewReadAloud {
                owner_id: owner.clone(),
                from_device_screen: true,
                target: target.clone(),
                agent_name: "Assistant".to_owned(),
                voice: state.voice_service(),
                vault: None,
                vault_open: None,
            })
            .await
            .unwrap();
        let mut ra_watch = state
            .voice_conversations()
            .watch(&owner, &read_aloud.conversation_id)
            .unwrap();
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "unlocked press with speaker ON", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        let saw_stop_playback =
            tokio::time::timeout(std::time::Duration::from_millis(500), async {
                loop {
                    if matches!(
                        ra_watch.events.recv().await,
                        Ok(VoiceConversationFeedEvent::StopPlayback)
                    ) {
                        return true;
                    }
                }
            })
            .await
            .unwrap_or(false);
        assert!(
            saw_stop_playback,
            "double press with ReadAloud open must send StopPlayback to halt current speech"
        );
        assert!(
            state
                .voice_conversations()
                .list(&owner)
                .iter()
                .any(|v| v.conversation_id == read_aloud.conversation_id),
            "double press must keep the ReadAloud session alive so speaker stays ON"
        );
        stop_press(&device).await;
        wait_talk_state(&device, "clear after unlocked speaker ON", |t| t.is_none()).await;
        drop(ra_watch);
        state
            .voice_conversations()
            .end(&owner, &read_aloud.conversation_id, "done")
            .await
            .unwrap();

        // 2. Unlocked + speaker OFF: press listens normally.
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "unlocked press with speaker OFF", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        stop_press(&device).await;
        wait_talk_state(&device, "clear after unlocked speaker OFF", |t| t.is_none()).await;

        // 3. Unlocked + live Talk open: press shows a clear word ("Talk is already open.")
        // instead of dropping silently, and clears itself automatically.
        let live_talk = state
            .voice_conversations()
            .start_step_by_step(
                NewConversation {
                    owner_id: owner.clone(),
                    from_device_screen: true,
                    target: target.clone(),
                    agent_name: "Assistant".to_owned(),
                    provider_id: String::new(),
                    voice: None,
                    vault: None,
                    invoker: std::sync::Arc::new(DummyTalkInvoker),
                },
                "Live voice is off.".to_owned(),
                std::sync::Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                    state.dictation_service(),
                    &owner,
                )),
                state.voice_service(),
            )
            .await
            .unwrap();
        let _live_watch = state
            .voice_conversations()
            .watch(&owner, &live_talk.conversation_id)
            .unwrap();
        trigger_press(&device).await;
        let notice = wait_talk_state(&device, "unlocked press while Talk open", |t| {
            t.as_ref()
                .is_some_and(|talk| talk.state == LockTalkState::Failed)
        })
        .await
        .unwrap();
        assert!(
            notice.answer.contains("Talk is already open"),
            "expected 'Talk is already open' notice, got {notice:?}"
        );
        wait_talk_state(&device, "auto-clear unlocked Talk-open notice", |t| {
            t.is_none()
        })
        .await;
        drop(_live_watch);
        state
            .voice_conversations()
            .end(&owner, &live_talk.conversation_id, "done")
            .await
            .unwrap();

        // 4. Unlocked + after a call: ignored during call, works immediately after call ends.
        let (modem, _) = state.calls().test_parts();
        let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
        state.reconcile_calls(ModemSignal::Modems).await;
        assert!(state.calls().call_open());
        trigger_press(&device).await;
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(
            device.talk().is_none(),
            "double press during an active call must keep the call screen undisturbed"
        );
        modem.hangup_call("0", &incoming.id).await.unwrap();
        state.reconcile_calls(ModemSignal::Calls).await;
        assert!(!state.calls().call_open());
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "unlocked press after call", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        stop_press(&device).await;
        wait_talk_state(&device, "clear after unlocked post-call", |t| t.is_none()).await;

        // --- LOCKED SCREEN ---
        // First confirm that a device-screen ReadAloud DOES close on lock, while a remote
        // (from_device_screen=false) ReadAloud stays open across lock.
        let local_ra = state
            .voice_conversations()
            .start_read_aloud(NewReadAloud {
                owner_id: owner.clone(),
                from_device_screen: true,
                target: target.clone(),
                agent_name: "Assistant".to_owned(),
                voice: state.voice_service(),
                vault: None,
                vault_open: None,
            })
            .await
            .unwrap();
        let _local_ra_watch = state
            .voice_conversations()
            .watch(&owner, &local_ra.conversation_id)
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        assert!(device.is_locked());
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !state.voice_conversations().list(&owner).is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "from_device_screen=true ReadAloud should close when phone locks"
            );
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        drop(_local_ra_watch);

        // 5. Locked + speaker ON (remote ReadAloud open with from_device_screen=false):
        // press MUST listen and send StopPlayback.
        let remote_ra = state
            .voice_conversations()
            .start_read_aloud(NewReadAloud {
                owner_id: owner.clone(),
                from_device_screen: false,
                target: target.clone(),
                agent_name: "Assistant".to_owned(),
                voice: state.voice_service(),
                vault: None,
                vault_open: None,
            })
            .await
            .unwrap();
        let mut remote_ra_watch = state
            .voice_conversations()
            .watch(&owner, &remote_ra.conversation_id)
            .unwrap();
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "locked press with speaker ON", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        let saw_stop = tokio::time::timeout(std::time::Duration::from_millis(500), async {
            loop {
                if matches!(
                    remote_ra_watch.events.recv().await,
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
            "locked press with ReadAloud open must send StopPlayback"
        );
        stop_press(&device).await;
        wait_talk_state(&device, "clear after locked speaker ON", |t| t.is_none()).await;
        drop(remote_ra_watch);
        state
            .voice_conversations()
            .end(&owner, &remote_ra.conversation_id, "done")
            .await
            .unwrap();

        // 6. Locked + speaker OFF: press listens normally.
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "locked press with speaker OFF", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        stop_press(&device).await;
        wait_talk_state(&device, "clear after locked speaker OFF", |t| t.is_none()).await;

        // 7. Locked + live Talk open (from_device_screen=false): shows "Talk is already open."
        // and clears itself automatically.
        let remote_talk = state
            .voice_conversations()
            .start_step_by_step(
                NewConversation {
                    owner_id: owner.clone(),
                    from_device_screen: false,
                    target: target.clone(),
                    agent_name: "Assistant".to_owned(),
                    provider_id: String::new(),
                    voice: None,
                    vault: None,
                    invoker: std::sync::Arc::new(DummyTalkInvoker),
                },
                "Live voice is off.".to_owned(),
                std::sync::Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                    state.dictation_service(),
                    &owner,
                )),
                state.voice_service(),
            )
            .await
            .unwrap();
        let _remote_talk_watch = state
            .voice_conversations()
            .watch(&owner, &remote_talk.conversation_id)
            .unwrap();
        trigger_press(&device).await;
        let notice = wait_talk_state(&device, "locked press while Talk open", |t| {
            t.as_ref()
                .is_some_and(|talk| talk.state == LockTalkState::Failed)
        })
        .await
        .unwrap();
        assert!(
            notice.answer.contains("Talk is already open"),
            "expected 'Talk is already open' notice while locked, got {notice:?}"
        );
        wait_talk_state(&device, "auto-clear locked Talk-open notice", |t| {
            t.is_none()
        })
        .await;
        drop(_remote_talk_watch);
        state
            .voice_conversations()
            .end(&owner, &remote_talk.conversation_id, "done")
            .await
            .unwrap();

        // 8. Locked + after a call: ignored during call, works after call ends.
        let locked_call = modem.simulate_incoming_call("0", "+491709998877").unwrap();
        state.reconcile_calls(ModemSignal::Calls).await;
        assert!(state.calls().call_open());
        trigger_press(&device).await;
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(device.talk().is_none());
        modem.hangup_call("0", &locked_call.id).await.unwrap();
        state.reconcile_calls(ModemSignal::Calls).await;
        assert!(!state.calls().call_open());
        trigger_press(&device).await;
        let shown = wait_talk_state(&device, "locked press after call", |t| t.is_some())
            .await
            .unwrap();
        assert_ne!(shown.state, LockTalkState::Failed);
        stop_press(&device).await;

        device
            .handle(DeviceCommand::Lock(LockCommand::Unlock {
                pin: DevicePin::new(""),
            }))
            .await
            .unwrap();
        runner.abort();
    }

    #[tokio::test]
    async fn finishable_audio_returns_eof_immediately_when_button_triggers_finish() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let (mut writer, reader) = tokio::io::duplex(256);
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let mut audio = super::FinishableAudio::new(reader, finish_rx);

        writer.write_all(b"abcd").await.unwrap();
        let mut buf = [0u8; 8];
        let n = audio.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"abcd");

        // Trigger "I have finished" while the writer is still open and idle -> must return EOF.
        finish_tx.send(()).unwrap();
        let eof = tokio::time::timeout(std::time::Duration::from_secs(1), audio.read(&mut buf))
            .await
            .expect("FinishableAudio must not block after finish signal")
            .unwrap();
        assert_eq!(eof, 0);
    }
}
