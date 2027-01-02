// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: listens after a double press of the phone's power key and shows what it hears on the lock screen.
#[cfg(any(
    any(test, feature = "test-support"),
    all(target_os = "linux", not(chariox_device_unsupported))
))]
use std::sync::Arc;

use super::KernelRuntimeState;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::device::TalkStopSource;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::local::{LockTalk, LockTalkState};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::future::Future as _;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::time::{Duration, Instant};

/// Wraps an `AsyncRead` audio stream so a button tap while listening can close the recorder
/// immediately with EOF (`Ok(0)`), causing `voice::press_to_talk::listen` to finalize and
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
use crate::voice::answer_voice::AnswerVoice;
use crate::voice::replies::{Piece, ReplyText, SentenceSplitter};
use tokio::sync::broadcast;

/// A press older than this belongs to the time before this machine's Chariox started.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const FRESH_MS: u64 = 2_000;

/// How long a press notice ("Talk is already open." / "Finish the call to talk.") stays on screen
/// before clearing itself.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const PRESS_NOTICE_DURATION: std::time::Duration = std::time::Duration::from_secs(3);

/// Spoken turns on the locked phone use the kernel's PIN wait for restricted actions; the agent
/// calls the tool directly and never tells the person "I can't, unlock first".
pub(super) const SPOKEN_WHILE_LOCKED: &str = "Spoken on the locked phone. Call the App or Chariox tool directly; \
     when an action needs the PIN, the phone asks the person for the PIN and runs it once entered. \
     Never tell the person you cannot do it or ask them to unlock first. Whenever the person asks to \
     call someone (in any wording, including a regular phone call), dial right away with \
     chariox.call.request (or chariox.call.place) without asking first; only open the Phone app \
     when they ask to open it. Do not bypass Chariox tools with scripts or raw commands for sending, \
     calling, paying or deleting. Your answer is read aloud: keep it short and plain.";

/// Spoken turns on a phone without a PIN need no lock wait; keep replies brief and plain.
pub(super) const SPOKEN_ANSWER_BRIEF: &str =
    "Whenever the person asks to call someone (in any wording, \
     including a regular phone call), dial right away with chariox.call.request (or \
     chariox.call.place) without asking first; only open the Phone app when they ask to open it. \
     Your answer is read aloud: keep it short and plain.";

/// As much of an answer as the lock screen shows and one breath of listening takes in.
pub(super) const SHOWN_CHARS: usize = 600;

pub struct TalkAgent {
    pub session_id: String,
    pub agent_id: String,
    pub name: String,
}

/// The agent's answer to one prompt, sentence by sentence while it is written.
pub(super) struct Reply {
    session_id: String,
    agent_id: String,
    pub(super) prompt_id: String,
    pieces: broadcast::Receiver<ReplyText>,
    /// Any durable write may be the end of the turn.
    settled: broadcast::Receiver<crate::durable_state::DurableStateEvent>,
    splitter: SentenceSplitter,
    /// The agent works on this prompt, not on an earlier one any more.
    began: bool,
    pub(super) only_bound: bool,
    ended: bool,
    ready: std::collections::VecDeque<Piece>,
}

impl Reply {
    pub(super) async fn next_piece(&mut self, state: &KernelRuntimeState) -> Option<Piece> {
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
        if piece
            .prompt_id
            .as_deref()
            .map_or(self.only_bound, |id| id != self.prompt_id)
        {
            return;
        }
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
                last_words.unwrap_or_else(|| "The agent stopped without an answer.".to_owned())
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

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
mod phone_peer;

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) enum TalkFocus {
    None,
    Local(TalkAgent),
    Remote(crate::local::LockTalkAgent),
}

impl KernelRuntimeState {
    /// The phone stops listening when the key handler takes the press back (one more press, a dark screen), on a
    /// tap, when a call comes, and when the phone is unlocked: outside the lock screen nothing would say that it records.
    /// An answer is still said to its end after the unlock.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn run_press_to_talk(&self) {
        self.keep_speech_loaded();
        // Single microphone owner shared across double-press / Talk and "Hey phone" so the two
        // listeners never open competing pw-record streams or overlap spoken notices.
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
    async fn show_press_notice(
        &self,
        pressed_ms: u64,
        presses: &mut tokio::sync::watch::Receiver<Option<u64>>,
        talk_stops: &mut tokio::sync::watch::Receiver<u64>,
        notice: &str,
        stop_on_call: bool,
    ) -> Option<bool> {
        let device = self.device_services();
        device.clear_talk_press_if(pressed_ms);
        let _ = *presses.borrow_and_update();
        let _ = *talk_stops.borrow_and_update();
        device.show_talk(Some(LockTalk {
            answer: notice.to_owned(),
            ..LockTalk::new(LockTalkState::Failed)
        }));
        let mut re_pressed = false;
        tokio::select! {
            biased;
            changed = presses.changed() => {
                if changed.is_err() {
                    return None;
                }
                re_pressed = presses.borrow().is_some();
            }
            changed = talk_stops.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
            () = self.call_opens(), if stop_on_call => {}
            () = tokio::time::sleep(PRESS_NOTICE_DURATION) => {}
        }
        device.show_talk(None);
        Some(re_pressed)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_to_presses(&self, mic_owner: &tokio::sync::Mutex<()>) {
        let device = self.device_services();
        let mut presses = device.subscribe_talk_press();
        let mut talk_stops = device.subscribe_talk_stop();
        loop {
            let pressed = *presses.borrow_and_update();
            if let Some(pressed_ms) = pressed {
                if is_fresh(pressed_ms) {
                    let owner = self.kernel_owner_user_id();
                    if self.owned.calls.call_open() {
                        let Some(re_pressed) = self
                            .show_press_notice(
                                pressed_ms,
                                &mut presses,
                                &mut talk_stops,
                                "Finish the call to talk.",
                                false,
                            )
                            .await
                        else {
                            return;
                        };
                        if re_pressed {
                            continue;
                        }
                        if presses.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    if self.voice_conversations().has_live_conversation(&owner) {
                        let Some(re_pressed) = self
                            .show_press_notice(
                                pressed_ms,
                                &mut presses,
                                &mut talk_stops,
                                "Talk is already open.",
                                true,
                            )
                            .await
                        else {
                            return;
                        };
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
                    let read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
                    let turn_started = Instant::now();
                    let mut replaced = false;
                    // For both locked and unlocked Talk, only a NEW press replaces this turn;
                    // Stop/Button/Power events are handled via `talk_stop_event` inside
                    // `talk_on_lock_screen` / `talk_while_unlocked` so tapping Done speaking
                    // finishes and sends spoken words while Power cancels.
                    let press_interrupt = async {
                        presses
                            .wait_for(|next| next.is_some() && *next != pressed)
                            .await
                            .map(|_| ())
                    };
                    tokio::select! {
                        biased;
                        changed = press_interrupt => {
                            if changed.is_err() {
                                return;
                            }
                            log_talk_end("turn", "double_press", "new_press", turn_started.elapsed());
                            replaced = true;
                        }
                        () = self.call_opens() => {
                            log_talk_end("turn", "double_press", "call", turn_started.elapsed());
                        }
                        () = async {
                            if started_unlocked {
                                self.talk_while_unlocked(read_aloud_pause, mic_owner).await;
                            } else {
                                self.talk_on_lock_screen(read_aloud_pause, mic_owner).await;
                            }
                        } => {}
                    }
                    if replaced {
                        device.clear_talk_press_if(pressed_ms);
                        continue;
                    }
                }
                // Always clear handled, ignored, or call/stop-interrupted presses (even when
                // Hey phone is disabled) so a stale talk_press never blocks later short power
                // presses from locking the screen after the grace period.
                device.clear_talk_press_if(pressed_ms);
            }
            device.show_talk(None);
            if presses.changed().await.is_err() {
                return;
            }
        }
    }

    /// Loading takes longer than the question. Who talks to the locked phone finds the models loaded.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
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
        read_aloud_pause: crate::voice::conversation::ReadAloudPause,
        mic_owner: &tokio::sync::Mutex<()>,
    ) {
        let device = self.device_services();
        let mut talk_stops = device.subscribe_talk_stop_event();
        let _ = *talk_stops.borrow_and_update();
        device.lock_to_talk().await;
        let unlocked = async {
            let mut locked = device.subscribe_lock_changes();
            // The sender lives as long as the device services do.
            let _ = locked.wait_for(|locked| !locked).await;
            device.show_talk(None);
        };
        let mut unlocked = std::pin::pin!(unlocked);
        if !device.talks_while_locked() {
            device.show_talk(Some(LockTalk::new(LockTalkState::TurnedOff)));
            tokio::select! {
                biased;
                () = &mut unlocked => {}
                _ = talk_stops.changed() => {
                    device.show_talk(None);
                }
            }
            return;
        }
        let owner = self.kernel_owner_user_id();
        let agent = self.talk_focus(&owner);
        if matches!(agent, TalkFocus::None) && self.talk_sessions.is_none() {
            device.show_talk(Some(LockTalk::new(LockTalkState::NoAgent)));
            tokio::select! {
                biased;
                () = &mut unlocked => {}
                _ = talk_stops.changed() => {
                    device.show_talk(None);
                }
            }
            return;
        }
        // Behind a PIN the phone answers its owner only. Without one, a swipe opens it for anybody.
        let voice = if device.is_pin_configured() {
            let calls = &self.owned.calls;
            let Some(voice) = calls
                .owner_voice()
                .and_then(|voice| voice.check_for_microphone(&owner))
            else {
                device.show_talk(Some(LockTalk::new(LockTalkState::VoiceNotRecorded)));
                tokio::select! {
                    biased;
                    () = &mut unlocked => {}
                    _ = talk_stops.changed() => {
                        device.show_talk(None);
                    }
                }
                return;
            };
            Some(voice)
        } else {
            None
        };
        // An Assistant's program starts while the person still talks, so that the first question does not wait for it. An
        // ordinary agent's starts with the question.
        let name = self.prepare_talk(&agent);
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
        let mut finish_tx = Some(finish_tx);
        let mut finished_by_button = false;
        let mut power_stop_at: Option<Instant> = None;
        let listen_started = Instant::now();
        let listen = async {
            let _mic_guard = mic_owner.lock().await;
            self.listen_on_lock_screen(name, voice, finish_rx).await
        };
        tokio::pin!(listen);
        let heard = loop {
            tokio::select! {
                biased;
                () = &mut unlocked => {
                    log_talk_end("listening", "double_press", "unlock", listen_started.elapsed());
                    return;
                }
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let source = talk_stops.borrow_and_update().1;
                    match source {
                        TalkStopSource::Button | TalkStopSource::Power if !finished_by_button => {
                            finished_by_button = true;
                            if source == TalkStopSource::Power {
                                power_stop_at = Some(Instant::now());
                            }
                            if let Some(tx) = finish_tx.take() {
                                let _ = tx.send(());
                            }
                        }
                        TalkStopSource::Button | TalkStopSource::Power => {}
                        TalkStopSource::PowerCancel | TalkStopSource::DarkScreen => {
                            log_talk_end(
                                "listening",
                                "double_press",
                                source.as_str(),
                                listen_started.elapsed(),
                            );
                            device.show_talk(None);
                            return;
                        }
                    }
                }
                heard = &mut listen => {
                    let reason = if power_stop_at.is_some() {
                        "power"
                    } else if finished_by_button {
                        "button"
                    } else {
                        listening_result_reason(heard.state)
                    };
                    log_talk_end("listening", "double_press", reason, listen_started.elapsed());
                    break heard;
                }
            }
        };
        if let Some(stop_at) = power_stop_at {
            if await_power_cancel_callback(stop_at, &mut talk_stops).await {
                log_talk_end(
                    "listening",
                    "double_press",
                    "power_cancel_callback",
                    listen_started.elapsed(),
                );
                device.show_talk(None);
                return;
            }
        }
        let answer = async {
            if heard.state == LockTalkState::Heard {
                let reading_started = Instant::now();
                let speak = self.answer_spoken(&owner, &agent, heard.words.clone(), true);
                tokio::pin!(speak);
                loop {
                    tokio::select! {
                        biased;
                        changed = talk_stops.changed() => {
                            if changed.is_err() {
                                device.show_talk(None);
                                break;
                            }
                            let source = talk_stops.borrow_and_update().1;
                            // Cell 5: blanking the screen while agent speaks/works only toggles the screen.
                            if source == TalkStopSource::DarkScreen {
                                continue;
                            }
                            log_talk_end(
                                "reading",
                                "double_press",
                                source.as_str(),
                                reading_started.elapsed(),
                            );
                            device.show_talk(None);
                            break;
                        }
                        () = &mut speak => {
                            log_talk_end(
                                "reading",
                                "double_press",
                                "finished",
                                reading_started.elapsed(),
                            );
                            break;
                        }
                    }
                }
            } else {
                device.show_talk(Some(heard));
            }
            drop(read_aloud_pause);
        };
        let mut dismiss_stops = device.subscribe_talk_stop_event();
        let _ = *dismiss_stops.borrow_and_update();
        let dismiss_or_unlock = async {
            tokio::select! {
                biased;
                () = &mut unlocked => {}
                _ = dismiss_stops.changed() => {
                    device.show_talk(None);
                }
            }
        };
        tokio::join!(answer, dismiss_or_unlock);
    }

    /// Test hook returning the exact `(session_id, agent_id, name)` that double press resolves to.
    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn press_to_talk_target_for_test(&self, owner: &str) -> Option<(String, String, String)> {
        self.talk_agent(owner)
            .map(|agent| (agent.session_id, agent.agent_id, agent.name))
    }

    /// Row 2429: double press on an unlocked phone talks to the focused agent without locking it.
    /// If the phone locks in between (timer, PIN), locked rules hold again immediately.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn talk_while_unlocked(
        &self,
        read_aloud_pause: crate::voice::conversation::ReadAloudPause,
        mic_owner: &tokio::sync::Mutex<()>,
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
        let agent = self.talk_focus(&owner);
        if matches!(agent, TalkFocus::None) && self.talk_sessions.is_none() {
            device.show_talk(Some(LockTalk::new(LockTalkState::NoAgent)));
            tokio::select! {
                biased;
                () = &mut locked_in_between => {}
                _ = talk_stops.changed() => {}
            }
            device.show_talk(None);
            return;
        }
        let name = self.prepare_talk(&agent);
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();
        let mut finish_tx = Some(finish_tx);
        let mut finished_by_button = false;
        let mut power_stop_at: Option<Instant> = None;
        let listen_started = Instant::now();
        // No owner-voice gate while unlocked; if the phone locks before the person finishes
        // speaking, stop listening immediately so unverified speech never runs under locked rules.
        let listen = async {
            let _mic_guard = mic_owner.lock().await;
            self.listen_while_unlocked(name, finish_rx).await
        };
        tokio::pin!(listen);
        let heard = loop {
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
                    match source {
                        TalkStopSource::Button | TalkStopSource::Power if !finished_by_button => {
                            finished_by_button = true;
                            if source == TalkStopSource::Power {
                                power_stop_at = Some(Instant::now());
                            }
                            if let Some(tx) = finish_tx.take() {
                                let _ = tx.send(());
                            }
                        }
                        TalkStopSource::Button | TalkStopSource::Power => {}
                        TalkStopSource::PowerCancel | TalkStopSource::DarkScreen => {
                            log_talk_end(
                                "listening",
                                "double_press_unlocked",
                                source.as_str(),
                                listen_started.elapsed(),
                            );
                            device.show_talk(None);
                            return;
                        }
                    }
                }
                heard = &mut listen => {
                    let reason = if power_stop_at.is_some() {
                        "power"
                    } else if finished_by_button {
                        "button"
                    } else {
                        listening_result_reason(heard.state)
                    };
                    log_talk_end("listening", "double_press_unlocked", reason, listen_started.elapsed());
                    break heard;
                }
            }
        };
        if let Some(stop_at) = power_stop_at {
            if await_power_cancel_callback(stop_at, &mut talk_stops).await {
                log_talk_end(
                    "listening",
                    "double_press_unlocked",
                    "power_cancel_callback",
                    listen_started.elapsed(),
                );
                device.show_talk(None);
                return;
            }
        }
        if device.is_locked() {
            device.show_talk(None);
            return;
        }
        let answered = async {
            if heard.state == LockTalkState::Heard {
                self.answer_spoken(&owner, &agent, heard.words.clone(), false)
                    .await;
            } else {
                device.show_talk(Some(heard));
            }
        };
        tokio::pin!(answered);
        let mut stopped_during_answer = false;
        loop {
            tokio::select! {
                biased;
                () = &mut locked_in_between => {
                    device.show_talk(None);
                    return;
                }
                changed = talk_stops.changed() => {
                    if changed.is_err() {
                        stopped_during_answer = true;
                        break;
                    }
                    let source = talk_stops.borrow_and_update().1;
                    // Cell 5: blanking the screen while agent speaks/works only toggles the screen.
                    if source == TalkStopSource::DarkScreen {
                        continue;
                    }
                    stopped_during_answer = true;
                    break;
                }
                () = &mut answered => {
                    break;
                }
            }
        }
        drop(read_aloud_pause);
        if stopped_during_answer {
            device.show_talk(None);
            return;
        }
        // Keep the answer visible until the person ends it via Stop/Power/new press or the phone locks.
        tokio::select! {
            biased;
            () = &mut locked_in_between => {}
            _ = talk_stops.changed() => {}
        }
        device.show_talk(None);
    }

    /// Row 2429: unlocked speech capture, leaving locked `listen_on_lock_screen` untouched.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_while_unlocked(
        &self,
        agent: &str,
        finish_rx: tokio::sync::oneshot::Receiver<()>,
    ) -> LockTalk {
        use crate::voice::press_to_talk::{listen, record};
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return named(LockTalk::new(LockTalkState::NoSpeechModel));
        }
        let Some(Ok(recorder)) = device
            .sound_tool("pw-record")
            .map(|(recorder, runtime_dir)| record(&recorder, &runtime_dir))
        else {
            return named(LockTalk::new(LockTalkState::NoMicrophone));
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
        named(
            listen(
                FinishableAudio::new(recorder, finish_rx),
                transcriber,
                None,
                show,
            )
            .await,
        )
    }

    /// Row 2429: unlocked answer streaming and playback, leaving locked `answer_aloud` untouched.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn answer_while_unlocked(&self, owner: &str, agent: &TalkAgent, words: String) {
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
        show(LockTalkState::Thinking, "");
        let asked = std::time::Instant::now();
        let mut reply = self.follow_reply(agent);
        reply.prompt_id = match self.ask_spoken(owner, agent, &words).await {
            Ok(prompt_id) => prompt_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "the agent did not take what was said to the unlocked phone",
                    serde_json::json!({ "error": error.to_string() }),
                );
                return show(LockTalkState::Failed, "");
            }
        };
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let write = async {
            let mut answer = String::new();
            while let Some(piece) = reply.next_piece(self).await {
                let spoken = piece.words(SHOWN_CHARS);
                if spoken.is_empty() {
                    continue;
                }
                if answer.chars().count() < SHOWN_CHARS {
                    answer = format!("{answer} {spoken}").trim_start().to_owned();
                    show(LockTalkState::Answering, &answer);
                }
                let _ = sentences.send(spoken);
            }
            drop(sentences);
            answer
        };
        let (answer, voice) = tokio::join!(write, self.say_sentences(owner, to_say, asked));
        show(LockTalkState::Answered, &answer);
        self.tell_own_voice(owner, agent, &voice);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) fn prepare_talk<'a>(&self, focus: &'a TalkFocus) -> &'a str {
        match focus {
            TalkFocus::Local(agent) => {
                self.spawn_assistant_provider_prewarm(&agent.session_id, &agent.agent_id);
                &agent.name
            }
            TalkFocus::Remote(agent) => agent.name.as_deref().unwrap_or(&agent.agent_id),
            TalkFocus::None => "Assistant",
        }
    }

    /// Only accepted words may create a thread. Listening, silence and a refused voice never do.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn answer_spoken(
        &self,
        owner: &str,
        focus: &TalkFocus,
        words: String,
        locked: bool,
    ) {
        if words.trim().is_empty()
            || owner != self.kernel_owner_user_id()
            || self.device_services().is_locked() != locked
        {
            return;
        }
        let agent = match focus {
            TalkFocus::Remote(agent) => {
                return self.answer_remote(owner, agent, words, locked).await
            }
            TalkFocus::Local(agent) => Some(agent),
            TalkFocus::None => None,
        };
        let first = if agent.is_none() {
            self.ensure_talk_agent(owner).await
        } else {
            None
        };
        // Creation can take time. Never submit unverified words across a lock boundary.
        if self.device_services().is_locked() != locked {
            return;
        }
        let Some(agent) = agent.or(first.as_ref()) else {
            self.device_services()
                .show_talk(Some(LockTalk::new(LockTalkState::NoAgent)));
            return;
        };
        if locked {
            self.answer_aloud(owner, agent, words).await;
        } else {
            self.answer_while_unlocked(owner, agent, words).await;
        }
    }

    /// Use the same serialized EnsureDefault as the bar, including a concurrent first prompt.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn ensure_talk_agent(&self, owner: &str) -> Option<TalkAgent> {
        use crate::local::{
            AssistantChoices, AssistantsRequest, AssistantsResult, LocalDaemonRequest,
            LocalDaemonResponse,
        };
        use crate::runtime::command::{KernelCommand, KernelCommandSource};
        let sessions = self.talk_sessions.as_deref()?;
        let defaults = self.seed_session_agent_defaults(None).unwrap_or_default();
        let request = AssistantsRequest::EnsureDefault {
            choices: AssistantChoices {
                provider: defaults.provider,
                model: defaults.model,
                effort: defaults.effort,
                account_profile: defaults.account_profile,
            },
            after_ms: None,
        };
        let mut command = KernelCommand::from_local_request_with_source(
            format!("spoken-assistant-{:032x}", rand::random::<u128>()),
            KernelCommandSource::DaemonBackground,
            None,
            None,
            &LocalDaemonRequest::Assistants(request.clone()),
        );
        command.caller.user_id = Some(owner.to_owned());
        match Box::pin(crate::runtime::interactive_command_dispatcher::assistants(
            sessions,
            self.clone(),
            command,
            request,
        ))
        .await
        {
            Ok(LocalDaemonResponse::Assistants {
                result: AssistantsResult::Ensured { assistant, .. },
            }) => Some(TalkAgent {
                session_id: assistant.thread.session_id,
                agent_id: assistant.thread.agent_id,
                name: assistant.name,
            }),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "could not start the first assistant",
                    serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
            Ok(_) => unreachable!("EnsureDefault returns the ensured assistant"),
        }
    }

    /// The agent on the phone's screen, and otherwise the default (or first visible) Assistant.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn talk_agent(&self, owner: &str) -> Option<TalkAgent> {
        match self.talk_focus(owner) {
            TalkFocus::Local(agent) => Some(agent),
            _ => None,
        }
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn remote_talk_target_for_test(&self, owner: &str) -> Option<crate::local::LockTalkAgent> {
        match self.talk_focus(owner) {
            TalkFocus::Remote(agent) => Some(agent),
            _ => None,
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) fn talk_focus(&self, owner: &str) -> TalkFocus {
        let selected = self.device_services().talk_to();
        if let Some(remote) = selected.as_ref().filter(|a| a.kernel_id.is_some()) {
            return TalkFocus::Remote(remote.clone());
        }
        let on_screen = selected.and_then(|agent| {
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
        on_screen
            .or_else(|| {
                let assistant = self.default_or_first_assistant_readonly(owner)?;
                Some(TalkAgent {
                    session_id: assistant.thread.session_id,
                    agent_id: assistant.thread.agent_id,
                    name: assistant.name,
                })
            })
            .map_or(TalkFocus::None, TalkFocus::Local)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_on_lock_screen(
        &self,
        agent: &str,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        finish_rx: tokio::sync::oneshot::Receiver<()>,
    ) -> LockTalk {
        use crate::voice::press_to_talk::record;
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let Some(Ok(recorder)) = device
            .sound_tool("pw-record")
            .map(|(recorder, runtime_dir)| record(&recorder, &runtime_dir))
        else {
            return named(LockTalk::new(LockTalkState::NoMicrophone));
        };
        self.listen_on_lock_screen_from(
            agent,
            FinishableAudio::new(recorder, finish_rx),
            voice,
            None,
        )
        .await
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn listen_on_lock_screen_from<S: tokio::io::AsyncRead + Unpin>(
        &self,
        agent: &str,
        recorder: S,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        initial_noise_floor_dbfs: Option<f32>,
    ) -> LockTalk {
        use crate::voice::press_to_talk::listen_with_owner_filter_and_noise_floor;
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return named(LockTalk::new(LockTalkState::NoSpeechModel));
        }
        let owner = self.kernel_owner_user_id();
        let owner_filter = self
            .owned
            .calls
            .owner_voice()
            .and_then(|ov| ov.check_for_dictation_filter(&owner));
        let transcriber: Arc<dyn crate::calls::CallTranscriber> = Arc::new(
            crate::calls::LocalCallTranscriber::for_phone_call(dictation, &owner),
        );
        // Most often they are loaded already.
        let locked = self.device_services_arc();
        self.load_speech(voice.clone(), move || locked.is_locked());
        let show = |talk| device.show_talk(Some(named(talk)));
        named(
            listen_with_owner_filter_and_noise_floor(
                recorder,
                transcriber,
                voice,
                owner_filter,
                initial_noise_floor_dbfs,
                show,
            )
            .await,
        )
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
    /// sentence by sentence while the agent writes.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn answer_aloud(&self, owner: &str, agent: &TalkAgent, words: String) {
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
        show(LockTalkState::Thinking, "");
        let asked = std::time::Instant::now();
        // Followed from before the prompt, so that nothing of a quick answer is missed.
        let mut reply = self.follow_reply(agent);
        reply.prompt_id = match self.ask_spoken(owner, agent, &words).await {
            Ok(prompt_id) => prompt_id,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "voice.press_to_talk",
                    "the agent did not take what was said to the locked phone",
                    serde_json::json!({ "error": error.to_string() }),
                );
                return show(LockTalkState::Failed, "");
            }
        };
        let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
        let write = async {
            let mut answer = String::new();
            while let Some(piece) = reply.next_piece(self).await {
                let spoken = piece.words(SHOWN_CHARS);
                if spoken.is_empty() {
                    continue;
                }
                if answer.chars().count() < SHOWN_CHARS {
                    answer = format!("{answer} {spoken}").trim_start().to_owned();
                    show(LockTalkState::Answering, &answer);
                }
                // Nobody says it when there is no voice; it is on the screen all the same.
                let _ = sentences.send(spoken);
            }
            drop(sentences);
            answer
        };
        let (answer, voice) = tokio::join!(write, self.say_sentences(owner, to_say, asked));
        show(LockTalkState::Answered, &answer);
        self.tell_own_voice(owner, agent, &voice);
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn ask_spoken_for_owner(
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
            attachment_id.clone(),
            agent_id,
            words,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(if guarded {
            SPOKEN_WHILE_LOCKED
        } else {
            SPOKEN_ANSWER_BRIEF
        });
        let mut submission = self
            .submit_prepared_agent_trigger_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                None,
            )
            .await?;
        let (submitted_id, was_queued) = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => {
                if let Some(runtime_dispatch) = submission.dispatch.as_ref() {
                    self.start_active_turn_with_trace_id(
                        &runtime_dispatch.session_id,
                        &runtime_dispatch.agent_id,
                        prompt.id(),
                        &runtime_dispatch.provider_run_id,
                        "app-agent-prompt",
                    );
                }
                (prompt.id().to_owned(), false)
            }
            crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                (prompt.id().to_owned(), true)
            }
        };
        if let Some(runtime_dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(runtime_dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(remote_dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(remote_dispatch);
        }
        // Row 3423 (Cells 6 & 7): if a turn was already running, steer these words INTO the
        // running turn via the product's existing steer path instead of leaving them queued behind it.
        // Return the active running turn's prompt_id so `follow_reply` streams the steered reply.
        if was_queued {
            match self
                .steer_queued_prompt_with_external_authority(
                    &session_id,
                    agent_id,
                    &attachment_id,
                    &submitted_id,
                    None,
                )
                .await
            {
                Ok(steered) => {
                    if let Some(active_id) = steered
                        .session
                        .active_prompt_for_agent(agent_id)
                        .map(|prompt| prompt.id().to_owned())
                    {
                        return Ok(active_id);
                    }
                }
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "voice.press_to_talk",
                        "spoken steer fell back to queued prompt",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "prompt_id": submitted_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
        Ok(submitted_id)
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
        let owner = self.kernel_owner_user_id();
        let sentence = self.spoken_pin_prompt_for_turn(session_id, agent_id);
        self.speak_locked_notice_aloud(&owner, sentence).await;
    }

    /// Best-effort speaks a short plain notice aloud on the phone speaker while locked
    /// (for PIN prompts, offline/failure lines, or whole-sentence voice refusals).
    /// Silently skips without `pw-play`. Callers must race this inside cancellation checks
    /// (`run_post_wake` / `listen_to_presses`) so Stop, a ring, or a new Talk press aborts
    /// playback immediately without overwriting the display with a stale status.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn speak_locked_notice_aloud(&self, owner: &str, sentence: &str) {
        if self.device_services().sound_tool("pw-play").is_none() {
            return;
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(sentence.to_owned());
        drop(tx);
        let _ = self
            .say_sentences(owner, rx, std::time::Instant::now())
            .await;
    }

    /// Shows `Answering`, speaks `line`, and transitions to `final_state` only if the future is
    /// not dropped by cancellation (Stop, incoming call, new Talk press, or unlock).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn speak_locked_status_aloud(
        &self,
        owner: &str,
        name: &str,
        words: &str,
        final_state: LockTalkState,
        line: &str,
    ) {
        let device = self.device_services();
        let show = |state| {
            if device.is_locked() {
                device.show_talk(Some(LockTalk {
                    words: words.to_owned(),
                    agent: name.to_owned(),
                    answer: line.to_owned(),
                    ..LockTalk::new(state)
                }));
            }
        };
        show(LockTalkState::Answering);
        self.speak_locked_notice_aloud(owner, line).await;
        show(final_state);
    }

    /// Says each sentence with the person's voice service, or with the phone's own voice when that fails. Without any,
    /// the answer is only shown.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn say_sentences(
        &self,
        owner: &str,
        mut sentences: tokio::sync::mpsc::UnboundedReceiver<String>,
        asked: std::time::Instant,
    ) -> AnswerVoice {
        let mut speaker = None;
        let mut voice = AnswerVoice::default();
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

    pub(super) fn follow_reply(&self, agent: &TalkAgent) -> Reply {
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
            only_bound: false,
            ended: false,
            ready: Default::default(),
        }
    }

    /// Whether `prompt_id` is the turn the agent works on now.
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
    pub async fn run_press_to_talk(&self) {
        #[cfg(any(
            any(test, feature = "test-support"),
            all(target_os = "linux", not(chariox_device_unsupported))
        ))]
        self.keep_speech_loaded();
    }
}

/// Matches `TALK_SECOND_PRESS_SECS` (350 ms) in `kiosk_screen.py` plus a 30 ms IPC margin.
/// Sending starts immediately on Press 1 (audio capture ends and ASR runs in parallel with this
/// window), and dispatch to the agent is gated on this callback window so a second press within
/// 350 ms always cancels BEFORE anything reaches the agent (tracker #2164 12:53Z).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const DOUBLE_PRESS_CANCEL_WINDOW: std::time::Duration = std::time::Duration::from_millis(380);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) async fn await_power_cancel_callback(
    power_stop_at: Instant,
    talk_stops: &mut tokio::sync::watch::Receiver<(u64, TalkStopSource)>,
) -> bool {
    if talk_stops.has_changed().unwrap_or(false) {
        let source = talk_stops.borrow_and_update().1;
        if matches!(
            source,
            TalkStopSource::PowerCancel | TalkStopSource::DarkScreen
        ) {
            return true;
        }
    }
    let remaining = DOUBLE_PRESS_CANCEL_WINDOW.saturating_sub(power_stop_at.elapsed());
    if remaining.is_zero() {
        return false;
    }
    let deadline = tokio::time::Instant::now() + remaining;
    loop {
        tokio::select! {
            biased;
            changed = talk_stops.changed() => {
                if changed.is_err() {
                    return true;
                }
                let source = talk_stops.borrow_and_update().1;
                if matches!(source, TalkStopSource::PowerCancel | TalkStopSource::DarkScreen) {
                    return true;
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                return false;
            }
        }
    }
}

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod row_2557_finishable_audio_tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test]
    async fn finishable_audio_returns_eof_immediately_when_button_triggers_finish() {
        let (mut writer, reader) = tokio::io::duplex(256);
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let mut audio = super::FinishableAudio::new(reader, finish_rx);

        writer.write_all(b"abcd").await.unwrap();
        let mut buf = [0u8; 8];
        let n = audio.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"abcd");

        // Trigger "I have finished" while writer is still open and idle -> must return EOF at once.
        finish_tx.send(()).unwrap();
        let eof = tokio::time::timeout(std::time::Duration::from_secs(1), audio.read(&mut buf))
            .await
            .expect("FinishableAudio must not block after finish signal")
            .unwrap();
        assert_eq!(eof, 0);
    }

    #[tokio::test]
    async fn power_cancel_callback_aborts_before_dispatch_and_adds_zero_wait_after_window() {
        use crate::device::TalkStopSource;

        // Case 1: 2nd press arrives 50 ms after Press 1 -> called back immediately before dispatch.
        let (tx, mut rx) = tokio::sync::watch::channel((0_u64, TalkStopSource::Power));
        let stop_at = std::time::Instant::now();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            tx.send_modify(|(seq, kind)| {
                *seq += 1;
                *kind = TalkStopSource::PowerCancel;
            });
        });
        let cancelled = super::await_power_cancel_callback(stop_at, &mut rx).await;
        cancel_task.await.unwrap();
        assert!(
            cancelled,
            "double press within 350 ms must call back send before agent dispatch"
        );

        // Case 2: ASR took >= 380 ms -> single press adds 0 ms wait.
        let (_tx2, mut rx2) = tokio::sync::watch::channel((0_u64, TalkStopSource::Power));
        let old_stop = std::time::Instant::now() - std::time::Duration::from_millis(450);
        let check_start = std::time::Instant::now();
        let cancelled2 = super::await_power_cancel_callback(old_stop, &mut rx2).await;
        assert!(!cancelled2, "single press with no 2nd press must proceed");
        assert!(
            check_start.elapsed() < std::time::Duration::from_millis(20),
            "single press after window must add zero wait"
        );
    }
}
