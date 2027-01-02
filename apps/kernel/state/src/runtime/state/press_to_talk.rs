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
use crate::device::{TalkDisplayToken, TalkKeySignal, TalkStopSource};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::local::{LockTalk, LockTalkState};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::voice::press_to_talk::ListenEndReason;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::future::Future as _;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::sync::Mutex as StdMutex;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use std::time::{Duration, Instant};

/// Upper bound waiting for the microphone mutex or closing `pw-record` into FINISHING (`cal1` 1023255 Line 3).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) const MIC_LOCK_WAIT: Duration = Duration::from_secs(1);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) const CAPTURE_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) fn stop_source_to_end_reason(source: TalkStopSource) -> ListenEndReason {
    match source {
        TalkStopSource::Power => ListenEndReason::Power,
        TalkStopSource::Button => ListenEndReason::Stop,
        TalkStopSource::DarkScreen => ListenEndReason::Cancelled,
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnExit {
    Ended,
    Replaced,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn wait_notice_dismiss(
    signal: &mut tokio::sync::watch::Receiver<TalkKeySignal>,
    pressed_ms: u64,
) -> TurnExit {
    let seen = signal.borrow_and_update().ended_up_to;
    loop {
        let sig = *signal.borrow_and_update();
        if sig.pending_press(pressed_ms).is_some() {
            return TurnExit::Replaced;
        }
        if sig.ended_up_to > seen && sig.ended_talk(pressed_ms) {
            return TurnExit::Ended;
        }
        if signal.changed().await.is_err() {
            return TurnExit::Ended;
        }
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListenEndKind {
    Natural,
    Stopped(TalkStopSource),
    NewPress,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
enum UnlockedListenOutcome<T> {
    Finished {
        heard: Option<T>,
        end_kind: ListenEndKind,
        seen_ended_up_to: u64,
    },
    LockedInBetween,
    CallOpened,
    Closed,
}

/// Races an unlocked listening future (owning `Recorder` and `_mic_guard`) against external lock,
/// incoming calls, and `TalkKeySignal` (stops with `E >= S` and new presses with `N2 > S && N2 > E`).
/// - On external lock or incoming call: drops `listen` immediately (tearing down `pw-record` and
///   releasing `mic_owner`) before returning.
/// - On Power/Button/DarkScreen/NewPress: closes the recorder via `finish_tx` and lets `listen`
///   return cleanly within `CAPTURE_CLOSE_TIMEOUT` so its captured words ALWAYS enter FINISHING
///   (`cal1` 1023255 Line 3).
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[allow(clippy::too_many_arguments)]
async fn race_unlocked_listen<T, L, K, C>(
    listen: L,
    locked_in_between: K,
    call_opens: C,
    signal: &mut tokio::sync::watch::Receiver<TalkKeySignal>,
    started_ms: u64,
    finish_tx: &mut Option<tokio::sync::oneshot::Sender<()>>,
    external_end_reason: &Arc<StdMutex<Option<ListenEndReason>>>,
) -> UnlockedListenOutcome<T>
where
    L: std::future::Future<Output = T>,
    K: std::future::Future<Output = ()>,
    C: std::future::Future<Output = ()>,
{
    tokio::pin!(listen);
    tokio::pin!(locked_in_between);
    tokio::pin!(call_opens);

    let close_for = |reason: ListenEndReason,
                     finish_tx: &mut Option<tokio::sync::oneshot::Sender<()>>| {
        if let Ok(mut slot) = external_end_reason.lock() {
            *slot = Some(reason);
        }
        if let Some(tx) = finish_tx.take() {
            let _ = tx.send(());
        }
    };

    loop {
        let sig = *signal.borrow_and_update();
        if sig.pending_press(started_ms).is_some() {
            let reason = if sig.ended_talk(started_ms) {
                stop_source_to_end_reason(sig.end_source)
            } else {
                ListenEndReason::Power
            };
            close_for(reason, finish_tx);
            let heard = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut listen)
                .await
                .ok();
            return UnlockedListenOutcome::Finished {
                heard,
                end_kind: ListenEndKind::NewPress,
                seen_ended_up_to: sig.ended_up_to,
            };
        }
        if sig.ended_talk(started_ms) {
            let source = sig.end_source;
            close_for(stop_source_to_end_reason(source), finish_tx);
            let heard = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut listen)
                .await
                .ok();
            return UnlockedListenOutcome::Finished {
                heard,
                end_kind: ListenEndKind::Stopped(source),
                seen_ended_up_to: sig.ended_up_to,
            };
        }
        tokio::select! {
            biased;
            () = &mut call_opens => {
                return UnlockedListenOutcome::CallOpened;
            }
            () = &mut locked_in_between => {
                return UnlockedListenOutcome::LockedInBetween;
            }
            changed = signal.changed() => {
                if changed.is_err() {
                    return UnlockedListenOutcome::Closed;
                }
            }
            heard = &mut listen => {
                return UnlockedListenOutcome::Finished {
                    heard: Some(heard),
                    end_kind: ListenEndKind::Natural,
                    seen_ended_up_to: signal.borrow_and_update().ended_up_to,
                };
            }
        }
    }
}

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
use crate::voice::answer_voice::{AnswerAudioOutput, AnswerVoice, PlayoutClock, PrefetchedCloud};
use crate::voice::replies::{Piece, ReplyText, SentenceSplitter};
use tokio::sync::broadcast;

/// A press older than this belongs to the time before this machine's Chariox started.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const FRESH_MS: u64 = 2_000;

/// How long a press notice ("Talk is already open." / "Finish the call to talk.") stays on screen
/// before clearing itself.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const PRESS_NOTICE_DURATION: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const UNLOCKED_ANSWERED_TERMINAL_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const UNLOCKED_NOTICE_TERMINAL_GRACE: std::time::Duration = std::time::Duration::from_secs(6);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn unlocked_talk_terminal_grace(state: LockTalkState) -> std::time::Duration {
    match state {
        LockTalkState::Answered => UNLOCKED_ANSWERED_TERMINAL_GRACE,
        _ => UNLOCKED_NOTICE_TERMINAL_GRACE,
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn wait_for_unlocked_talk_terminal_dismiss<F: std::future::Future<Output = ()>>(
    locked: F,
    talk_stops: &mut tokio::sync::watch::Receiver<(u64, TalkStopSource)>,
    timeout: std::time::Duration,
) {
    tokio::select! {
        biased;
        () = locked => {}
        _ = talk_stops.changed() => {}
        () = tokio::time::sleep(timeout) => {}
    }
}

/// Shared spoken-turn instructions (calling, language, pre-tool sentence, notes order, and
/// read-aloud answer rules) kept once so unlocked and locked turns never drift or contradict.
macro_rules! spoken_shared_guidance {
    () => {
        "Whenever the person asks to call someone (in any wording, including a regular phone \
         call), dial right away with chariox.call.request (or chariox.call.place) without asking \
         first; only open the Phone app when they ask to open it. Reply in the language the \
         person spoke. If you need a tool, first write one short sentence that says what you do \
         now — naming the thing or the person, for example \"I'm ringing the dentist.\" or \"I'm \
         looking at your Friday.\" (\"One moment\" or \"Let me check\" alone says nothing) — then \
         use the tool at once in the same reply; if no tool is needed, start with the answer \
         itself. Your own notes, memory and files come after the answer, never before it. Your \
         answer is read aloud: after an action, one short plain sentence stating what you did and \
         naming who any message went to (or, if it failed, what went wrong or what you need); for \
         a question, give everything asked, as short as possible; do not read back or quote a \
         message body unless asked."
    };
}

/// Spoken turns on the locked phone use the kernel's PIN wait for restricted actions; the agent
/// calls the tool directly and never tells the person "I can't, unlock first".
pub(super) const SPOKEN_WHILE_LOCKED: &str = concat!(
    "Spoken on the locked phone from speech-to-text; watch for phonetic mishearings of names and \
     languages (such as 'finish' for 'Finnish' or 'polish' for 'Polish') and keep each \
     recipient's exact spelling from Contacts. Call the App or Chariox tool directly; when an \
     action needs the PIN, the phone asks the person for the PIN and runs it once entered. Never \
     tell the person you cannot do it or ask them to unlock first. Do not bypass Chariox tools \
     with scripts or raw commands for sending, calling, paying or deleting. ",
    spoken_shared_guidance!()
);

/// Spoken turns on an unlocked phone need no lock wait; keep replies brief, direct, and plain.
pub(super) const SPOKEN_ANSWER_BRIEF: &str = concat!(
    "Spoken request from speech-to-text; watch for phonetic mishearings of names and languages \
     (such as 'finish' for 'Finnish' or 'polish' for 'Polish') and keep each recipient's exact \
     spelling from Contacts. ",
    spoken_shared_guidance!()
);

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

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
static TEST_TRANSCRIBER_OVERRIDE: std::sync::Mutex<Option<Arc<dyn crate::calls::CallTranscriber>>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
static TEST_TRANSCRIBER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) type TalkFinishSender = tokio::sync::mpsc::UnboundedSender<FinishJob>;

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) enum FinishSource {
    Manual(Box<crate::voice::press_to_talk::CapturedManualTalk>),
    AutoEnd(Box<crate::voice::press_to_talk::CapturedAutoEnd>),
    Ready(LockTalk),
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct FinishJob {
    pub(super) source: FinishSource,
    pub(super) owner: String,
    pub(super) focus: TalkFocus,
    pub(super) agent_name: String,
    pub(super) started_locked: bool,
    pub(super) reply_tx: tokio::sync::oneshot::Sender<FinishedTurn>,
    pub(super) _finishing_guard: crate::device::FinishingTalkGuard,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) enum FinishedTurn {
    LocalReady {
        heard: LockTalk,
        agent: TalkAgent,
        reply: Reply,
    },
    LocalFailed {
        heard: LockTalk,
    },
    RemoteReady {
        handle: phone_peer::RemoteSpokenHandle,
        notice: String,
    },
    RemoteFailed {
        heard: LockTalk,
        target: crate::local::LockTalkAgent,
        state: LockTalkState,
    },
    NoAgent,
    NoPrompt(LockTalk),
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
mod phone_peer;

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) enum TalkFocus {
    None,
    Local(TalkAgent),
    Remote(crate::local::LockTalkAgent),
}

/// Maximum age of a handed-off live wake-word recorder before double-press ignores it and opens a
/// fresh `pw-record` stream instead.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const LIVE_MIC_HANDOFF_MAX_AGE: Duration = Duration::from_secs(2);

/// Already-open `pw-record` stream and short trailing PCM handed from `"Hey phone"` straight into
/// locked double-press so the first syllable is never lost to PipeWire teardown and cold re-open.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct LiveMicHandoff {
    pub(super) pressed_ms: u64,
    pub(super) handed_at: Instant,
    pub(super) recorder: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    pub(super) pre_roll: Vec<u8>,
}

/// Drops dead leading silence from a handed-off `"Hey phone"` pre-roll while keeping a 40 ms
/// lead-in before any speech already spoken during double-press.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn trim_leading_silence_pre_roll(pre_roll: Vec<u8>) -> Vec<u8> {
    const FRAME_BYTES: usize = 640; // 20 ms @ 16 kHz mono s16le
    const VOICE_ONSET_DBFS: f32 = -42.0;
    const LEAD_IN_FRAMES: usize = 2; // 40 ms before first voiced frame
    let n_frames = pre_roll.len() / FRAME_BYTES;
    if n_frames == 0 {
        return Vec::new();
    }
    let first_voiced = (0..n_frames).find(|&i| {
        let frame = &pre_roll[i * FRAME_BYTES..(i + 1) * FRAME_BYTES];
        let mut sum_sq = 0.0_f64;
        for s in frame.chunks_exact(2) {
            let v = i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0;
            sum_sq += v * v;
        }
        let rms = (sum_sq / 320.0).sqrt();
        let db = if rms > 1e-9 {
            20.0 * rms.log10() as f32
        } else {
            -120.0
        };
        db >= VOICE_ONSET_DBFS
    });
    match first_voiced {
        Some(idx) => {
            let keep_from = idx.saturating_sub(LEAD_IN_FRAMES) * FRAME_BYTES;
            pre_roll[keep_from..].to_vec()
        }
        None => Vec::new(),
    }
}

/// Coordinates single microphone ownership, zero-gap live recorder handoff from `"Hey phone"` to
/// locked double-press, and Half-1 listening arbitration so `"Hey phone"` never races to re-open
/// the microphone before `talk_on_lock_screen` claims a handed-off stream.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct MicCoordinator {
    owner: tokio::sync::Mutex<()>,
    handoff: StdMutex<Option<LiveMicHandoff>>,
    press_listening: tokio::sync::watch::Sender<bool>,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl MicCoordinator {
    pub(super) fn new() -> Self {
        let (press_listening, _) = tokio::sync::watch::channel(false);
        Self {
            owner: tokio::sync::Mutex::new(()),
            handoff: StdMutex::new(None),
            press_listening,
        }
    }

    pub(super) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.owner.lock().await
    }

    pub(super) fn subscribe_press_listening(&self) -> tokio::sync::watch::Receiver<bool> {
        self.press_listening.subscribe()
    }

    pub(super) fn begin_press_listening(&self, pressed_ms: u64) -> PressListeningGuard<'_> {
        let _ = self.press_listening.send_replace(true);
        PressListeningGuard {
            mic: self,
            pressed_ms,
        }
    }

    pub(super) fn store_handoff(&self, handoff: LiveMicHandoff) {
        let mut slot = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(handoff);
    }

    pub(super) fn take_handoff_for_press(
        &self,
        pressed_ms: u64,
    ) -> Option<(Box<dyn tokio::io::AsyncRead + Send + Unpin>, Vec<u8>)> {
        let mut slot = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
        let handoff = slot.take()?;
        if handoff.pressed_ms == pressed_ms
            && handoff.handed_at.elapsed() < LIVE_MIC_HANDOFF_MAX_AGE
        {
            Some((handoff.recorder, handoff.pre_roll))
        } else {
            None
        }
    }

    pub(super) fn clear_handoff_up_to(&self, pressed_ms: u64) {
        let mut slot = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|handoff| handoff.pressed_ms <= pressed_ms)
        {
            *slot = None;
        }
    }

    pub(super) fn clear_handoff(&self) {
        let mut slot = self.handoff.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub(super) struct PressListeningGuard<'a> {
    mic: &'a MicCoordinator,
    pressed_ms: u64,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl Drop for PressListeningGuard<'_> {
    fn drop(&mut self) {
        self.mic.clear_handoff_up_to(self.pressed_ms);
        let _ = self.mic.press_listening.send_replace(false);
    }
}

impl KernelRuntimeState {
    /// The phone stops listening when the key handler takes the press back (one more press, a dark screen), on a
    /// tap, when a call comes, and when the phone is unlocked: outside the lock screen nothing would say that it records.
    /// An answer is still said to its end after the unlock.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub async fn run_press_to_talk(&self) {
        self.keep_speech_loaded();
        // Publish inactive talk state at kernel startup so any stale `chariox-kiosk-talk-state`
        // left from a previous run or crash is cleared immediately.
        self.device_services().report_kiosk_talk_state(false, None);
        // Single microphone coordinator shared across double-press / Talk and "Hey phone" so the
        // two listeners never open competing pw-record streams and locked double-press can reuse
        // "Hey phone"'s already-open stream with zero teardown/re-open gap.
        let mic = MicCoordinator::new();
        // Single FIFO finish queue shared by double-press and "Hey phone": slots are taken the
        // instant LISTENING ends (after recorder and mic lock are dropped), so Talk 2 takes the
        // microphone and screen at once while Talk 1's words still finish and deliver in order.
        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::join!(
            self.listen_to_presses(&mic, &finish_tx),
            self.listen_for_hey_phone(&mic, &finish_tx),
            self.run_finish_worker(finish_rx),
            self.load_speech_while_locked()
        );
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn run_finish_worker(
        &self,
        mut finish_rx: tokio::sync::mpsc::UnboundedReceiver<FinishJob>,
    ) {
        while let Some(job) = finish_rx.recv().await {
            let outcome = self
                .execute_finish_job(
                    job.source,
                    &job.owner,
                    job.focus,
                    &job.agent_name,
                    job.started_locked,
                )
                .await;
            let send_res = job.reply_tx.send(outcome);
            if let Err(dropped) = send_res {
                // Background finish (turn already moved on to a newer talk or ended): never draw or
                // speak; only leave a quiet Room notice if prompt delivery failed (`cal1` 1014670 #7).
                match dropped {
                    FinishedTurn::LocalFailed { .. } => {
                        self.notify_background_finish_failure(
                            &job.owner,
                            None,
                            "Could not send your spoken message",
                        );
                    }
                    FinishedTurn::RemoteFailed { target, .. } => {
                        self.notify_background_finish_failure(
                            &job.owner,
                            Some((&target.session_id, &target.agent_id)),
                            "Could not deliver your spoken message to the remote agent",
                        );
                    }
                    FinishedTurn::NoPrompt(heard) if heard.state == LockTalkState::Failed => {
                        // cal1 1022357 small #2: background recognition failure with no words
                        // still leaves a quiet Room notice instead of disappearing silently.
                        self.notify_background_finish_failure(
                            &job.owner,
                            None,
                            "Could not understand your spoken message",
                        );
                    }
                    _ => {}
                }
            }
            drop(job._finishing_guard);
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn notify_background_finish_failure(
        &self,
        owner: &str,
        target: Option<(&str, &str)>,
        title: &str,
    ) {
        let resolved = target
            .map(|(s, a)| (s.to_owned(), a.to_owned()))
            .or_else(|| self.talk_agent(owner).map(|a| (a.session_id, a.agent_id)));
        let Some((session_id, agent_id)) = resolved else {
            return;
        };
        if let Ok(room) = self.owned.session_store.get_session(&session_id) {
            let notice = crate::runtime::person_inbox::PersonNotice {
                title: title.to_owned(),
                body: None,
                link: None,
                priority: Default::default(),
            };
            let _ =
                crate::runtime::person_inbox::notify_person(self, &room, &agent_id, owner, notice);
        }
    }

    /// Executes Half 2 (FINISHING) strictly without touching the microphone, screen, or speaker:
    /// finishes recognition (bounded by `MANUAL_FINISH_TIMEOUT`), subscribes `follow_reply` before
    /// sending, and hands off the message to the agent captured when the talk began.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn execute_finish_job(
        &self,
        source: FinishSource,
        owner: &str,
        focus: TalkFocus,
        agent_name: &str,
        started_locked: bool,
    ) -> FinishedTurn {
        let mut heard = match source {
            FinishSource::Manual(cap) => {
                crate::voice::press_to_talk::finish_manual_stop(
                    *cap,
                    crate::voice::press_to_talk::MANUAL_FINISH_TIMEOUT,
                    |_| {},
                )
                .await
            }
            FinishSource::AutoEnd(cap) => {
                crate::voice::press_to_talk::finish_auto_end(
                    *cap,
                    crate::voice::press_to_talk::MANUAL_FINISH_TIMEOUT,
                    |_| {},
                )
                .await
            }
            FinishSource::Ready(heard) => heard,
        };
        if heard.agent.is_empty() {
            heard.agent = agent_name.to_owned();
        }
        if heard.state != LockTalkState::Heard || heard.words.trim().is_empty() {
            return FinishedTurn::NoPrompt(heard);
        }
        if owner != self.kernel_owner_user_id() {
            return FinishedTurn::NoPrompt(heard);
        }
        // Per orch21 1014784 #1: a talk that ended on the open phone is sent at once even if the
        // phone locked afterwards (no voice check afterwards, no waiting for unlock, never dropped).
        // Agent permissions in `ask_spoken_for_owner` / `start_remote_spoken` follow current lock.
        match focus {
            TalkFocus::Remote(target) => {
                match self
                    .begin_remote_spoken(owner, &target, heard.words.clone(), started_locked)
                    .await
                {
                    Ok(handle) => FinishedTurn::RemoteReady {
                        handle,
                        notice: heard.answer,
                    },
                    Err(state) => FinishedTurn::RemoteFailed {
                        heard,
                        target,
                        state,
                    },
                }
            }
            TalkFocus::Local(agent) => {
                let mut reply = self.follow_reply(&agent);
                match self.ask_spoken(owner, &agent, &heard.words).await {
                    Ok(prompt_id) => {
                        reply.prompt_id = prompt_id;
                        FinishedTurn::LocalReady {
                            heard,
                            agent,
                            reply,
                        }
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "voice.press_to_talk",
                            "the agent did not take what was said",
                            serde_json::json!({ "error": error.to_string(), "started_locked": started_locked }),
                        );
                        FinishedTurn::LocalFailed { heard }
                    }
                }
            }
            TalkFocus::None => {
                let Some(agent) = self.ensure_talk_agent(owner).await else {
                    return FinishedTurn::NoAgent;
                };
                let mut reply = self.follow_reply(&agent);
                match self.ask_spoken(owner, &agent, &heard.words).await {
                    Ok(prompt_id) => {
                        reply.prompt_id = prompt_id;
                        FinishedTurn::LocalReady {
                            heard,
                            agent,
                            reply,
                        }
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "voice.press_to_talk",
                            "the agent did not take what was said",
                            serde_json::json!({ "error": error.to_string(), "started_locked": started_locked }),
                        );
                        FinishedTurn::LocalFailed { heard }
                    }
                }
            }
        }
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn stream_local_reply_pieces(
        &self,
        reply: &mut Reply,
        started_locked: bool,
        sentences: tokio::sync::mpsc::UnboundedSender<String>,
        mut on_draw: impl FnMut(&str),
    ) -> String {
        let device = self.device_services();
        let may_speak = || started_locked || !device.is_locked();
        if !may_speak() {
            return String::new();
        }
        let mut answer = String::new();
        while let Some(piece) = reply.next_piece(self).await {
            if !may_speak() {
                break;
            }
            let spoken = piece.words(SHOWN_CHARS);
            if spoken.is_empty() {
                continue;
            }
            if answer.chars().count() < SHOWN_CHARS {
                answer = format!("{answer} {spoken}").trim_start().to_owned();
                on_draw(&answer);
            }
            let _ = sentences.send(spoken);
        }
        drop(sentences);
        answer
    }

    /// Streams and speaks an already-handed-off `FinishedTurn` inside the turn's own task so a new
    /// press, Power, call, or lock cancels display and voice playback at once (`cal1` 1014670 #2).
    /// Drawing follows `is_locked() == started_locked`; speaking/reading follows
    /// `started_locked || !is_locked()` (`cal1` 1022357 #1: unlocking while locked answers aloud
    /// to the end as on main; only an open-ended talk that locked afterwards stays silent).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn present_finished_turn(
        &self,
        owner: &str,
        finished: FinishedTurn,
        started_locked: bool,
        talk_owner: TalkDisplayToken,
    ) -> bool {
        let device = self.device_services();
        let may_draw = || device.is_locked() == started_locked;
        let may_speak = || started_locked || !device.is_locked();
        match finished {
            FinishedTurn::LocalReady {
                heard,
                agent,
                mut reply,
            } => {
                if !may_speak() {
                    return true;
                }
                let show = |state, answer: &str| {
                    if may_draw() {
                        device.show_talk_for(
                            talk_owner,
                            Some(LockTalk {
                                words: heard.words.clone(),
                                agent: agent.name.clone(),
                                answer: answer.to_owned(),
                                ..LockTalk::new(state)
                            }),
                        );
                    }
                };
                let notice = heard.answer.trim();
                show(LockTalkState::Thinking, notice);
                let asked = std::time::Instant::now();
                // Row 3205 step 3: open the speaker only after listening ended and the question
                // was accepted so microphone capture, Bluetooth routing, music, and empty turns
                // are untouched, while warming `pw-play` while the model thinks.
                let prestarted_speaker = self.prestart_talk_speaker(owner);
                let (sentences, to_say) = tokio::sync::mpsc::unbounded_channel();
                if !notice.is_empty() {
                    let _ = sentences.send(notice.to_owned());
                }
                let write = self.stream_local_reply_pieces(
                    &mut reply,
                    started_locked,
                    sentences,
                    |answer| show(LockTalkState::Answering, answer),
                );
                let (answer, voice) = tokio::join!(
                    write,
                    self.say_sentences_with_speaker(owner, to_say, asked, prestarted_speaker)
                );
                show(LockTalkState::Answered, &answer);
                self.tell_own_voice(owner, &agent, &voice);
                true
            }
            FinishedTurn::LocalFailed { heard } => {
                if may_draw() {
                    device.show_talk_for(
                        talk_owner,
                        Some(LockTalk {
                            words: heard.words,
                            agent: heard.agent,
                            ..LockTalk::new(LockTalkState::Failed)
                        }),
                    );
                }
                true
            }
            FinishedTurn::RemoteReady { handle, notice } => {
                if may_speak() {
                    self.stream_remote_spoken(owner, handle, talk_owner, notice.trim())
                        .await;
                }
                true
            }
            FinishedTurn::RemoteFailed {
                heard,
                target,
                state,
            } => {
                if may_draw() || may_speak() {
                    self.show_remote_spoken_error(
                        owner,
                        &target,
                        &heard.words,
                        started_locked,
                        talk_owner,
                        state,
                    )
                    .await;
                }
                true
            }
            FinishedTurn::NoAgent => {
                if may_draw() {
                    device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::NoAgent)));
                }
                false
            }
            FinishedTurn::NoPrompt(heard) => {
                if may_draw() {
                    device.show_talk_for(talk_owner, Some(heard));
                }
                false
            }
        }
    }

    /// Enqueues a captured or ready talk into the shared FIFO queue in the background (dropping its
    /// presentation receiver so it never draws or speaks, only delivers in order).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) fn enqueue_background_source(
        &self,
        finish_tx: &TalkFinishSender,
        owner: &str,
        focus: TalkFocus,
        agent_name: &str,
        source: FinishSource,
        deliver_locked: bool,
    ) {
        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        let _ = finish_tx.send(FinishJob {
            source,
            owner: owner.to_owned(),
            focus,
            agent_name: agent_name.to_owned(),
            started_locked: deliver_locked,
            reply_tx,
            _finishing_guard: self.device_services().begin_finishing_talk(),
        });
    }

    /// Enqueues an already-finished `"Hey phone"` talk into the shared FIFO finish queue (`cal1` #1)
    /// and presents its answer inside the caller's cancellable `run_post_wake` future.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn finish_and_answer_ready(
        &self,
        finish_tx: &TalkFinishSender,
        owner: &str,
        focus: TalkFocus,
        agent_name: &str,
        heard: LockTalk,
        deliver_locked: bool,
        talk_owner: TalkDisplayToken,
    ) {
        let device = self.device_services();
        if device.is_locked() == deliver_locked {
            device.show_talk_for(
                talk_owner,
                Some(LockTalk {
                    words: heard.words.clone(),
                    agent: agent_name.to_owned(),
                    ..LockTalk::new(LockTalkState::Thinking)
                }),
            );
        }
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let job = FinishJob {
            source: FinishSource::Ready(heard),
            owner: owner.to_owned(),
            focus,
            agent_name: agent_name.to_owned(),
            started_locked: deliver_locked,
            reply_tx,
            _finishing_guard: device.begin_finishing_talk(),
        };
        if finish_tx.send(job).is_err() {
            return;
        }
        if let Ok(finished) = reply_rx.await {
            let _ = self
                .present_finished_turn(owner, finished, deliver_locked, talk_owner)
                .await;
        }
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
        signal: &mut tokio::sync::watch::Receiver<TalkKeySignal>,
        notice: &str,
        stop_on_call: bool,
    ) -> Option<bool> {
        let device = self.device_services();
        let talk_owner = device.claim_talk_display();
        // Refused press: tell kiosk immediately that no talk is active so `talking` clears and a
        // locked screen can darken again without waiting for the 10 s ack timeout.
        device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
        let seen_ended = signal.borrow_and_update().ended_up_to;
        device.show_talk_for(
            talk_owner,
            Some(LockTalk {
                answer: notice.to_owned(),
                ..LockTalk::new(LockTalkState::Failed)
            }),
        );
        let mut re_pressed = false;
        let timeout = tokio::time::sleep(PRESS_NOTICE_DURATION);
        tokio::pin!(timeout);
        loop {
            let sig = *signal.borrow_and_update();
            if sig.pending_press(pressed_ms).is_some() {
                re_pressed = true;
                break;
            }
            if sig.ended_up_to > seen_ended && sig.ended_talk(pressed_ms) {
                break;
            }
            tokio::select! {
                biased;
                changed = signal.changed() => {
                    if changed.is_err() {
                        device.clear_talk_for(talk_owner);
                        return None;
                    }
                }
                () = self.call_opens(), if stop_on_call => break,
                () = &mut timeout => break,
            }
        }
        device.clear_talk_for(talk_owner);
        Some(re_pressed)
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn listen_to_presses(&self, mic: &MicCoordinator, finish_tx: &TalkFinishSender) {
        let device = self.device_services();
        let mut signal = device.subscribe_talk_signal();
        let mut last_taken = device.taken_talk_press();
        loop {
            let sig = *signal.borrow_and_update();
            if let Some(pressed_ms) = sig.pending_press(last_taken) {
                last_taken = pressed_ms;
                device.note_talk_press_taken(pressed_ms);
                if is_fresh(pressed_ms) {
                    let owner = self.kernel_owner_user_id();
                    if self.owned.calls.call_open() {
                        mic.clear_handoff_up_to(pressed_ms);
                        log_talk_end("listening", "double_press", "call_open", Duration::ZERO);
                        let Some(re_pressed) = self
                            .show_press_notice(
                                pressed_ms,
                                &mut signal,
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
                        if signal.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    if self.voice_conversations().has_live_conversation(&owner) {
                        mic.clear_handoff_up_to(pressed_ms);
                        log_talk_end(
                            "listening",
                            "double_press",
                            "live_talk_open",
                            Duration::ZERO,
                        );
                        let Some(re_pressed) = self
                            .show_press_notice(
                                pressed_ms,
                                &mut signal,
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
                        if signal.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    // Row 2429: the kernel decides whether the phone was unlocked at press 1,
                    // never the page.
                    let started_unlocked = !device.is_locked();
                    let listening_guard = mic.begin_press_listening(pressed_ms);
                    let talk_owner = device.claim_talk_display();
                    device.report_kiosk_talk_state_for(talk_owner, true, Some(pressed_ms));
                    let read_aloud_pause = self.voice_conversations().suspend_read_aloud(&owner);
                    // cal1 1023255 Line 3: do NOT cancel a listening talk from an outer select;
                    // `talk_while_unlocked` and `talk_on_lock_screen` close the recorder and hand
                    // the FinishJob into `finish_tx` before returning `TurnExit::Replaced`.
                    let exit = if started_unlocked {
                        self.talk_while_unlocked(
                            read_aloud_pause,
                            mic,
                            listening_guard,
                            finish_tx,
                            talk_owner,
                            pressed_ms,
                        )
                        .await
                    } else {
                        self.talk_on_lock_screen(
                            read_aloud_pause,
                            mic,
                            listening_guard,
                            finish_tx,
                            talk_owner,
                            pressed_ms,
                        )
                        .await
                    };
                    if exit == TurnExit::Replaced {
                        // If the newer press was already ended before we start it, clear & report inactive.
                        if signal.borrow().pending_press(last_taken).is_none() {
                            device.clear_talk_for(talk_owner);
                            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
                        }
                        continue;
                    }
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
                    if signal.borrow().pending_press(last_taken).is_some() {
                        continue;
                    }
                } else {
                    mic.clear_handoff_up_to(pressed_ms);
                    // Stale press: report inactive for that press without clobbering a newer talk.
                    device.report_kiosk_talk_state(false, Some(pressed_ms));
                }
            }
            if signal.changed().await.is_err() {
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
        mic: &MicCoordinator,
        listening_guard: PressListeningGuard<'_>,
        finish_tx: &TalkFinishSender,
        talk_owner: TalkDisplayToken,
        pressed_ms: u64,
    ) -> TurnExit {
        let device = self.device_services();
        let mut signal = device.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();
        device.lock_to_talk().await;
        device.wake_talk_screen();
        let unlocked = async {
            let mut locked = device.subscribe_lock_changes();
            // The sender lives as long as the device services do.
            let _ = locked.wait_for(|locked| !locked).await;
        };
        let mut unlocked = std::pin::pin!(unlocked);
        if !device.talks_while_locked() {
            log_talk_end("listening", "double_press", "turned_off", Duration::ZERO);
            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::TurnedOff)));
            let exit = tokio::select! {
                biased;
                () = self.call_opens() => TurnExit::Ended,
                () = &mut unlocked => TurnExit::Ended,
                exit = wait_notice_dismiss(&mut signal, pressed_ms) => exit,
                () = tokio::time::sleep(PRESS_NOTICE_DURATION) => TurnExit::Ended,
            };
            device.clear_talk_for(talk_owner);
            return exit;
        }
        let owner = self.kernel_owner_user_id();
        let agent = self.talk_focus(&owner);
        if matches!(agent, TalkFocus::None) && self.talk_sessions.is_none() {
            log_talk_end("listening", "double_press", "no_agent", Duration::ZERO);
            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::NoAgent)));
            let exit = tokio::select! {
                biased;
                () = self.call_opens() => TurnExit::Ended,
                () = &mut unlocked => TurnExit::Ended,
                exit = wait_notice_dismiss(&mut signal, pressed_ms) => exit,
                () = tokio::time::sleep(PRESS_NOTICE_DURATION) => TurnExit::Ended,
            };
            device.clear_talk_for(talk_owner);
            return exit;
        }
        // Behind a PIN the phone answers its owner only. Without one, a swipe opens it for anybody.
        let voice = if device.is_pin_configured() {
            let calls = &self.owned.calls;
            let Some(voice) = calls
                .owner_voice()
                .and_then(|voice| voice.check_for_microphone(&owner))
            else {
                log_talk_end(
                    "listening",
                    "double_press",
                    "voice_not_recorded",
                    Duration::ZERO,
                );
                device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
                device.show_talk_for(
                    talk_owner,
                    Some(LockTalk::new(LockTalkState::VoiceNotRecorded)),
                );
                let exit = tokio::select! {
                    biased;
                    () = self.call_opens() => TurnExit::Ended,
                    () = &mut unlocked => TurnExit::Ended,
                    exit = wait_notice_dismiss(&mut signal, pressed_ms) => exit,
                    () = tokio::time::sleep(PRESS_NOTICE_DURATION) => TurnExit::Ended,
                };
                device.clear_talk_for(talk_owner);
                return exit;
            };
            Some(voice)
        } else {
            None
        };
        // An Assistant's program starts while the person still talks, so that the first question does not wait for it. An
        // ordinary agent's starts with the question.
        let name = self.prepare_talk(&agent).to_owned();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let mut unlocked_during_listen = false;
        let external_end_reason = Arc::new(StdMutex::new(None));
        let listen_started = Instant::now();
        // Half 1 (LISTENING): drops recorder + `_mic_guard` before returning `(source, end_kind, seen_ended)`.
        let (source, end_kind, seen_ended_up_to) = {
            // Bounded microphone-lock acquisition (`cal1` 1023255 Line 3): cancel cleanly before
            // opening the microphone if a call, stop, or newer press arrives first.
            let mic_guard = {
                let wait_mic = tokio::time::timeout(MIC_LOCK_WAIT, mic.lock());
                tokio::pin!(wait_mic);
                loop {
                    let sig = *signal.borrow_and_update();
                    if sig.pending_press(pressed_ms).is_some() {
                        return TurnExit::Replaced;
                    }
                    if sig.ended_talk(pressed_ms) {
                        return TurnExit::Ended;
                    }
                    tokio::select! {
                        biased;
                        () = self.call_opens() => {
                            log_talk_end("listening", "double_press", "call", listen_started.elapsed());
                            return TurnExit::Ended;
                        }
                        changed = signal.changed() => {
                            if changed.is_err() {
                                return TurnExit::Ended;
                            }
                        }
                        acquired = &mut wait_mic => match acquired {
                            Ok(guard) => break guard,
                            Err(_) => {
                                log_talk_end("listening", "double_press", "mic_busy", listen_started.elapsed());
                                return TurnExit::Ended;
                            }
                        },
                    }
                }
            };
            let handoff = mic.take_handoff_for_press(pressed_ms);
            let capture = self.capture_manual_talk(
                &name,
                true,
                voice,
                handoff,
                stop_rx,
                Arc::clone(&external_end_reason),
                talk_owner,
            );
            tokio::pin!(capture);
            let call_opens = self.call_opens();
            tokio::pin!(call_opens);
            let close_capture =
                |reason: ListenEndReason,
                 stop_tx: &mut Option<tokio::sync::oneshot::Sender<()>>| {
                    if let Ok(mut slot) = external_end_reason.lock() {
                        *slot = Some(reason);
                    }
                    if let Some(tx) = stop_tx.take() {
                        let _ = tx.send(());
                    }
                };
            let res = loop {
                let sig = *signal.borrow_and_update();
                if sig.pending_press(pressed_ms).is_some() {
                    let reason = if sig.ended_talk(pressed_ms) {
                        stop_source_to_end_reason(sig.end_source)
                    } else {
                        ListenEndReason::Power
                    };
                    close_capture(reason, &mut stop_tx);
                    let captured = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut capture)
                        .await
                        .ok();
                    log_talk_end(
                        "listening",
                        "double_press",
                        "new_press",
                        listen_started.elapsed(),
                    );
                    break Some((captured, ListenEndKind::NewPress, sig.ended_up_to));
                }
                if sig.ended_talk(pressed_ms) {
                    let source = sig.end_source;
                    close_capture(stop_source_to_end_reason(source), &mut stop_tx);
                    let captured = tokio::time::timeout(CAPTURE_CLOSE_TIMEOUT, &mut capture)
                        .await
                        .ok();
                    log_talk_end(
                        "listening",
                        "double_press",
                        source.as_str(),
                        listen_started.elapsed(),
                    );
                    break Some((captured, ListenEndKind::Stopped(source), sig.ended_up_to));
                }
                tokio::select! {
                    biased;
                    // orch21 1023263 #2 (Row 3215): incoming call during LISTENING sends nothing.
                    () = &mut call_opens => {
                        log_talk_end("listening", "double_press", "call", listen_started.elapsed());
                        break None;
                    }
                    () = &mut unlocked, if !unlocked_during_listen => {
                        // Row 3150: unlocking while listening keeps the session and words alive.
                        unlocked_during_listen = true;
                    }
                    changed = signal.changed() => {
                        if changed.is_err() {
                            log_talk_end("listening", "double_press", "closed", listen_started.elapsed());
                            break None;
                        }
                    }
                    captured = &mut capture => {
                        let reason = match &captured {
                            FinishSource::Manual(_) => "limit",
                            FinishSource::AutoEnd(c) => c.end_reason().as_str(),
                            FinishSource::Ready(t) => listening_result_reason(t.state),
                        };
                        log_talk_end("listening", "double_press", reason, listen_started.elapsed());
                        break Some((
                            Some(captured),
                            ListenEndKind::Natural,
                            signal.borrow_and_update().ended_up_to,
                        ));
                    }
                }
            };
            drop(mic_guard);
            drop(listening_guard);
            let Some((captured, end_kind, seen_ended)) = res else {
                device.clear_talk_for(talk_owner);
                return TurnExit::Ended;
            };
            let source = match captured {
                Some(source) => source,
                None => {
                    // Capture did not close within 1 s; preserve any shown words as fallback if present.
                    let shown = device.talk().map(|t| t.words).unwrap_or_default();
                    if !shown.trim().is_empty() && !device.is_pin_configured() {
                        FinishSource::Ready(LockTalk {
                            words: shown,
                            agent: name.clone(),
                            ..LockTalk::new(LockTalkState::Heard)
                        })
                    } else {
                        return if end_kind == ListenEndKind::NewPress {
                            TurnExit::Replaced
                        } else {
                            TurnExit::Ended
                        };
                    }
                }
            };
            (source, end_kind, seen_ended)
        };
        // Microphone is already released; take FIFO finish slot synchronously right now!
        let deliver_locked = device.is_locked() && !unlocked_during_listen;
        if end_kind == ListenEndKind::NewPress {
            self.enqueue_background_source(finish_tx, &owner, agent, &name, source, deliver_locked);
            drop(read_aloud_pause);
            return TurnExit::Replaced;
        }
        if end_kind == ListenEndKind::Stopped(TalkStopSource::DarkScreen) {
            // cal1 1023255 Line 3: dark screen still hands spoken words into the FIFO finish queue.
            self.enqueue_background_source(finish_tx, &owner, agent, &name, source, deliver_locked);
            drop(read_aloud_pause);
            device.clear_talk_for(talk_owner);
            return TurnExit::Ended;
        }
        if let FinishSource::Manual(ref cap) = source {
            if cap.spoke() && device.is_locked() == deliver_locked {
                device.show_talk_for(
                    talk_owner,
                    Some(LockTalk {
                        words: cap.shown_words().to_owned(),
                        agent: name.clone(),
                        ..LockTalk::new(LockTalkState::Understanding)
                    }),
                );
            }
        }
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let job = FinishJob {
            source,
            owner: owner.clone(),
            focus: agent,
            agent_name: name,
            started_locked: deliver_locked,
            reply_tx,
            _finishing_guard: device.begin_finishing_talk(),
        };
        if finish_tx.send(job).is_err() {
            drop(read_aloud_pause);
            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            return TurnExit::Ended;
        }
        if signal.borrow().pending_press(pressed_ms).is_some() {
            drop(reply_rx);
            drop(read_aloud_pause);
            return TurnExit::Replaced;
        }
        // Phase B (PRESENTING): FinishJob is already queued, so dropping presentation on new press
        // or incoming call is safe and never drops spoken words.
        let reading_started = Instant::now();
        let mut answer_relock = device.subscribe_lock_changes();
        let _ = *answer_relock.borrow_and_update();
        let mut answer_signal = signal.clone();
        let answer = async {
            let present = async {
                let Ok(finished) = reply_rx.await else {
                    return false;
                };
                self.present_finished_turn(&owner, finished, deliver_locked, talk_owner)
                    .await
            };
            tokio::pin!(present);
            let call_opens = self.call_opens();
            tokio::pin!(call_opens);
            let exit = loop {
                let sig = *answer_signal.borrow_and_update();
                if sig.pending_press(pressed_ms).is_some() {
                    log_talk_end(
                        "reading",
                        "double_press",
                        "new_press",
                        reading_started.elapsed(),
                    );
                    break TurnExit::Replaced;
                }
                if sig.ended_up_to > seen_ended_up_to && sig.ended_talk(pressed_ms) {
                    log_talk_end(
                        "reading",
                        "double_press",
                        sig.end_source.as_str(),
                        reading_started.elapsed(),
                    );
                    device.clear_talk_for(talk_owner);
                    break TurnExit::Ended;
                }
                tokio::select! {
                    biased;
                    () = &mut call_opens => {
                        log_talk_end("reading", "double_press", "call", reading_started.elapsed());
                        device.clear_talk_for(talk_owner);
                        break TurnExit::Ended;
                    }
                    _ = answer_relock.wait_for(|locked| *locked), if !deliver_locked => {
                        // cal1 1022357 #3 & orch21 1022389 #3: begun locked, unlocked during listening,
                        // then re-locked -> clear display & voice immediately.
                        log_talk_end(
                            "reading",
                            "double_press",
                            "lock",
                            reading_started.elapsed(),
                        );
                        device.clear_talk_for(talk_owner);
                        break TurnExit::Ended;
                    }
                    changed = answer_signal.changed() => {
                        if changed.is_err() {
                            device.clear_talk_for(talk_owner);
                            break TurnExit::Ended;
                        }
                    }
                    was_prompt = &mut present => {
                        if was_prompt {
                            log_talk_end(
                                "reading",
                                "double_press",
                                "finished",
                                reading_started.elapsed(),
                            );
                        }
                        break TurnExit::Ended;
                    }
                }
            };
            drop(read_aloud_pause);
            if exit != TurnExit::Replaced {
                // Listening and reading are over; tell kiosk Talk is no longer active so the locked
                // screen can darken naturally while the final card remains visible until dismissed.
                device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            }
            exit
        };
        let mut dismiss_signal = device.subscribe_talk_signal();
        let _ = *dismiss_signal.borrow_and_update();
        let mut dismiss_relock = device.subscribe_lock_changes();
        let _ = *dismiss_relock.borrow_and_update();
        let dismiss_or_unlock = async {
            let call_opens = self.call_opens();
            tokio::pin!(call_opens);
            loop {
                let sig = *dismiss_signal.borrow_and_update();
                if sig.pending_press(pressed_ms).is_some() {
                    return TurnExit::Replaced;
                }
                if sig.ended_up_to > seen_ended_up_to && sig.ended_talk(pressed_ms) {
                    device.clear_talk_for(talk_owner);
                    return TurnExit::Ended;
                }
                tokio::select! {
                    biased;
                    () = &mut call_opens => {
                        device.clear_talk_for(talk_owner);
                        return TurnExit::Ended;
                    }
                    () = &mut unlocked, if !unlocked_during_listen => {
                        device.clear_talk_for(talk_owner);
                        return TurnExit::Ended;
                    }
                    _ = dismiss_relock.wait_for(|locked| *locked), if !deliver_locked => {
                        // cal1 1022357 #3: never leave an open-talk answer readable after re-lock.
                        device.clear_talk_for(talk_owner);
                        return TurnExit::Ended;
                    }
                    changed = dismiss_signal.changed() => {
                        if changed.is_err() {
                            device.clear_talk_for(talk_owner);
                            return TurnExit::Ended;
                        }
                    }
                }
            }
        };
        let (a_exit, d_exit) = tokio::join!(answer, dismiss_or_unlock);
        if a_exit == TurnExit::Replaced || d_exit == TurnExit::Replaced {
            TurnExit::Replaced
        } else {
            TurnExit::Ended
        }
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

    /// Preserves heard words across an external lock during unlocked Talk: immediately reports
    /// `active: false` so the locked screen can go dark normally, shows `WaitsForUnlock` with the
    /// kept words, and enqueues the answer into the shared FIFO queue once unlocked.
    /// F3 (`cal1` 1023255): `WaitsForUnlock` ignores `ended_up_to` (`E`); only unlocking, Done
    /// (`pin_wait_cancelled`), an incoming call, or a new talk (`N2 > S`) ends that wait.
    /// F8: after unlock, answering still cancels and clears if the phone re-locks.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[allow(clippy::too_many_arguments)]
    async fn preserve_until_unlock_and_answer(
        &self,
        finish_tx: &TalkFinishSender,
        owner: &str,
        agent: TalkFocus,
        name: &str,
        preserved: String,
        talk_owner: TalkDisplayToken,
        pressed_ms: u64,
        signal: &mut tokio::sync::watch::Receiver<TalkKeySignal>,
    ) -> TurnExit {
        let device = self.device_services();
        // Listening is over; let the locked screen darken while the preserved words stay kept.
        device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
        if preserved.trim().is_empty() {
            device.clear_talk_for(talk_owner);
            return TurnExit::Ended;
        }
        device.show_talk_for(
            talk_owner,
            Some(LockTalk {
                words: preserved.clone(),
                agent: name.to_owned(),
                ..LockTalk::new(LockTalkState::WaitsForUnlock)
            }),
        );
        let mut unlock_wait = device.subscribe_lock_changes();
        let mut pin_cancel = device.subscribe_pin_wait_cancelled();
        let _ = *pin_cancel.borrow_and_update();
        let call_opens = self.call_opens();
        tokio::pin!(call_opens);
        let wait_result = loop {
            if signal
                .borrow_and_update()
                .pending_press(pressed_ms)
                .is_some()
            {
                break Err(TurnExit::Replaced);
            }
            tokio::select! {
                biased;
                () = &mut call_opens => break Err(TurnExit::Ended),
                changed = unlock_wait.wait_for(|locked| !*locked) => {
                    if changed.is_ok() {
                        break Ok(());
                    }
                    break Err(TurnExit::Ended);
                }
                _ = pin_cancel.changed() => break Err(TurnExit::Ended),
                changed = signal.changed() => {
                    if changed.is_err() {
                        break Err(TurnExit::Ended);
                    }
                }
            }
        };
        let exit = match wait_result {
            Err(exit) => exit,
            Ok(()) if !device.is_locked() => {
                let reading_started = Instant::now();
                let seen_ended_after_unlock = signal.borrow_and_update().ended_up_to;
                let mut relock_wait = device.subscribe_lock_changes();
                let _ = *relock_wait.borrow_and_update();
                let heard = LockTalk {
                    words: preserved,
                    agent: name.to_owned(),
                    ..LockTalk::new(LockTalkState::Heard)
                };
                let answer_fut = self.finish_and_answer_ready(
                    finish_tx, owner, agent, name, heard, false, talk_owner,
                );
                tokio::pin!(answer_fut);
                let answer_call = self.call_opens();
                tokio::pin!(answer_call);
                loop {
                    let sig = *signal.borrow_and_update();
                    if sig.pending_press(pressed_ms).is_some() {
                        log_talk_end(
                            "reading",
                            "double_press_unlocked",
                            "new_press",
                            reading_started.elapsed(),
                        );
                        break TurnExit::Replaced;
                    }
                    if sig.ended_up_to > seen_ended_after_unlock && sig.ended_talk(pressed_ms) {
                        log_talk_end(
                            "reading",
                            "double_press_unlocked",
                            sig.end_source.as_str(),
                            reading_started.elapsed(),
                        );
                        break TurnExit::Ended;
                    }
                    tokio::select! {
                        biased;
                        () = &mut answer_call => {
                            log_talk_end(
                                "reading",
                                "double_press_unlocked",
                                "call",
                                reading_started.elapsed(),
                            );
                            break TurnExit::Ended;
                        }
                        _ = relock_wait.wait_for(|locked| *locked) => {
                            // F8: re-lock while answering preserved open-talk words stops playback & clears card.
                            log_talk_end(
                                "reading",
                                "double_press_unlocked",
                                "lock",
                                reading_started.elapsed(),
                            );
                            break TurnExit::Ended;
                        }
                        changed = signal.changed() => {
                            if changed.is_err() {
                                break TurnExit::Ended;
                            }
                        }
                        () = &mut answer_fut => {
                            log_talk_end(
                                "reading",
                                "double_press_unlocked",
                                "finished",
                                reading_started.elapsed(),
                            );
                            break TurnExit::Ended;
                        }
                    }
                }
            }
            Ok(()) => TurnExit::Ended,
        };
        if exit != TurnExit::Replaced {
            device.clear_talk_for(talk_owner);
        }
        exit
    }

    /// Row 2429: double press on an unlocked phone talks to the focused agent without locking it.
    /// If the phone locks while LISTENING, preserve words in `WaitsForUnlock`. If the talk already
    /// ENDED on the open phone and locks afterwards, send at once (`orch21` 1014784 #1) while
    /// withholding display/voice on the locked screen.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn talk_while_unlocked(
        &self,
        read_aloud_pause: crate::voice::conversation::ReadAloudPause,
        mic: &MicCoordinator,
        listening_guard: PressListeningGuard<'_>,
        finish_tx: &TalkFinishSender,
        talk_owner: TalkDisplayToken,
        pressed_ms: u64,
    ) -> TurnExit {
        let device = self.device_services();
        let mut signal = device.subscribe_talk_signal();
        let _ = *signal.borrow_and_update();
        let locked_in_between = async {
            let mut locked = device.subscribe_lock_changes();
            let _ = locked.wait_for(|locked| *locked).await;
        };
        let mut locked_in_between = std::pin::pin!(locked_in_between);
        let owner = self.kernel_owner_user_id();
        let agent = self.talk_focus(&owner);
        if matches!(agent, TalkFocus::None) && self.talk_sessions.is_none() {
            log_talk_end(
                "listening",
                "double_press_unlocked",
                "no_agent",
                Duration::ZERO,
            );
            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            device.show_talk_for(talk_owner, Some(LockTalk::new(LockTalkState::NoAgent)));
            let seen_ended = signal.borrow_and_update().ended_up_to;
            let timeout = tokio::time::sleep(PRESS_NOTICE_DURATION);
            tokio::pin!(timeout);
            let exit = loop {
                let sig = *signal.borrow_and_update();
                if sig.pending_press(pressed_ms).is_some() {
                    break TurnExit::Replaced;
                }
                if sig.ended_up_to > seen_ended && sig.ended_talk(pressed_ms) {
                    break TurnExit::Ended;
                }
                tokio::select! {
                    biased;
                    () = self.call_opens() => break TurnExit::Ended,
                    () = &mut locked_in_between => break TurnExit::Ended,
                    changed = signal.changed() => {
                        if changed.is_err() {
                            break TurnExit::Ended;
                        }
                    }
                    () = &mut timeout => break TurnExit::Ended,
                }
            };
            device.clear_talk_for(talk_owner);
            return exit;
        }
        let name = self.prepare_talk(&agent).to_owned();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let mut stop_tx = Some(stop_tx);
        let external_end_reason = Arc::new(StdMutex::new(None));
        let listen_started = Instant::now();
        // Half 1 (LISTENING): drops recorder + `_mic_guard` before returning `(source, end_kind, seen_ended)`.
        let (source, end_kind, seen_ended_up_to) = {
            let mic_guard = {
                let wait_mic = tokio::time::timeout(MIC_LOCK_WAIT, mic.lock());
                tokio::pin!(wait_mic);
                loop {
                    let sig = *signal.borrow_and_update();
                    if sig.pending_press(pressed_ms).is_some() {
                        return TurnExit::Replaced;
                    }
                    if sig.ended_talk(pressed_ms) {
                        return TurnExit::Ended;
                    }
                    tokio::select! {
                        biased;
                        () = self.call_opens() => {
                            log_talk_end("listening", "double_press_unlocked", "call", listen_started.elapsed());
                            return TurnExit::Ended;
                        }
                        () = &mut locked_in_between => {
                            log_talk_end("listening", "double_press_unlocked", "lock", listen_started.elapsed());
                            return TurnExit::Ended;
                        }
                        changed = signal.changed() => {
                            if changed.is_err() {
                                return TurnExit::Ended;
                            }
                        }
                        acquired = &mut wait_mic => match acquired {
                            Ok(guard) => break guard,
                            Err(_) => {
                                log_talk_end("listening", "double_press_unlocked", "mic_busy", listen_started.elapsed());
                                return TurnExit::Ended;
                            }
                        },
                    }
                }
            };
            mic.clear_handoff_up_to(pressed_ms);
            let outcome = race_unlocked_listen(
                async {
                    let _mic_guard = mic_guard;
                    self.capture_manual_talk(
                        &name,
                        false,
                        None,
                        None,
                        stop_rx,
                        Arc::clone(&external_end_reason),
                        talk_owner,
                    )
                    .await
                },
                &mut locked_in_between,
                self.call_opens(),
                &mut signal,
                pressed_ms,
                &mut stop_tx,
                &external_end_reason,
            )
            .await;
            drop(listening_guard);
            match outcome {
                UnlockedListenOutcome::Finished {
                    heard,
                    end_kind,
                    seen_ended_up_to,
                } => {
                    let reason = match end_kind {
                        ListenEndKind::Stopped(s) => s.as_str(),
                        ListenEndKind::NewPress => "new_press",
                        ListenEndKind::Natural => match &heard {
                            Some(FinishSource::Manual(_)) => "limit",
                            Some(FinishSource::AutoEnd(c)) => c.end_reason().as_str(),
                            Some(FinishSource::Ready(t)) => listening_result_reason(t.state),
                            None => "timeout",
                        },
                    };
                    log_talk_end(
                        "listening",
                        "double_press_unlocked",
                        reason,
                        listen_started.elapsed(),
                    );
                    let source = match heard {
                        Some(source) => source,
                        None => {
                            let shown = device.talk().map(|t| t.words).unwrap_or_default();
                            if !shown.trim().is_empty() {
                                FinishSource::Ready(LockTalk {
                                    words: shown,
                                    agent: name.clone(),
                                    ..LockTalk::new(LockTalkState::Heard)
                                })
                            } else {
                                return if end_kind == ListenEndKind::NewPress {
                                    TurnExit::Replaced
                                } else {
                                    TurnExit::Ended
                                };
                            }
                        }
                    };
                    (source, end_kind, seen_ended_up_to)
                }
                UnlockedListenOutcome::LockedInBetween => {
                    log_talk_end(
                        "listening",
                        "double_press_unlocked",
                        "lock",
                        listen_started.elapsed(),
                    );
                    let preserved = device.talk().map(|t| t.words).unwrap_or_default();
                    let exit = self
                        .preserve_until_unlock_and_answer(
                            finish_tx,
                            &owner,
                            agent,
                            &name,
                            preserved,
                            talk_owner,
                            pressed_ms,
                            &mut signal,
                        )
                        .await;
                    drop(read_aloud_pause);
                    return exit;
                }
                UnlockedListenOutcome::CallOpened => {
                    // orch21 1023263 #2 (Row 3215): incoming call during LISTENING sends nothing.
                    log_talk_end(
                        "listening",
                        "double_press_unlocked",
                        "call",
                        listen_started.elapsed(),
                    );
                    device.clear_talk_for(talk_owner);
                    return TurnExit::Ended;
                }
                UnlockedListenOutcome::Closed => {
                    log_talk_end(
                        "listening",
                        "double_press_unlocked",
                        "closed",
                        listen_started.elapsed(),
                    );
                    return TurnExit::Ended;
                }
            }
        };
        // Microphone is already released; take FIFO finish slot synchronously right now!
        // Per orch21 1014784 #1: talk ended on open phone -> send at once even if phone locks next.
        if end_kind == ListenEndKind::NewPress {
            self.enqueue_background_source(finish_tx, &owner, agent, &name, source, false);
            drop(read_aloud_pause);
            return TurnExit::Replaced;
        }
        if end_kind == ListenEndKind::Stopped(TalkStopSource::DarkScreen) {
            self.enqueue_background_source(finish_tx, &owner, agent, &name, source, false);
            drop(read_aloud_pause);
            device.clear_talk_for(talk_owner);
            return TurnExit::Ended;
        }
        if let FinishSource::Manual(ref cap) = source {
            if cap.spoke() && !device.is_locked() {
                device.show_talk_for(
                    talk_owner,
                    Some(LockTalk {
                        words: cap.shown_words().to_owned(),
                        agent: name.clone(),
                        ..LockTalk::new(LockTalkState::Understanding)
                    }),
                );
            }
        }
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let job = FinishJob {
            source,
            owner: owner.clone(),
            focus: agent,
            agent_name: name,
            started_locked: false,
            reply_tx,
            _finishing_guard: device.begin_finishing_talk(),
        };
        if finish_tx.send(job).is_err() {
            drop(read_aloud_pause);
            device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
            return TurnExit::Ended;
        }
        if signal.borrow().pending_press(pressed_ms).is_some() {
            drop(reply_rx);
            drop(read_aloud_pause);
            return TurnExit::Replaced;
        }
        let reading_started = Instant::now();
        let mut stopped_during_answer = false;
        let present = async {
            let Ok(finished) = reply_rx.await else {
                return false;
            };
            self.present_finished_turn(&owner, finished, false, talk_owner)
                .await
        };
        tokio::pin!(present);
        let call_opens = self.call_opens();
        tokio::pin!(call_opens);
        let exit = loop {
            let sig = *signal.borrow_and_update();
            if sig.pending_press(pressed_ms).is_some() {
                log_talk_end(
                    "reading",
                    "double_press_unlocked",
                    "new_press",
                    reading_started.elapsed(),
                );
                break TurnExit::Replaced;
            }
            if sig.ended_up_to > seen_ended_up_to && sig.ended_talk(pressed_ms) {
                log_talk_end(
                    "reading",
                    "double_press_unlocked",
                    sig.end_source.as_str(),
                    reading_started.elapsed(),
                );
                stopped_during_answer = true;
                break TurnExit::Ended;
            }
            tokio::select! {
                biased;
                () = &mut call_opens => {
                    log_talk_end(
                        "reading",
                        "double_press_unlocked",
                        "call",
                        reading_started.elapsed(),
                    );
                    stopped_during_answer = true;
                    break TurnExit::Ended;
                }
                () = &mut locked_in_between => {
                    // Phone locked after talk ended: prompt still finishes and sends in FIFO worker,
                    // while we clear unlocked screen & audio immediately (`orch21` 1014784 #1).
                    log_talk_end(
                        "reading",
                        "double_press_unlocked",
                        "lock",
                        reading_started.elapsed(),
                    );
                    drop(read_aloud_pause);
                    device.clear_talk_for(talk_owner);
                    device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
                    return TurnExit::Ended;
                }
                changed = signal.changed() => {
                    if changed.is_err() {
                        stopped_during_answer = true;
                        break TurnExit::Ended;
                    }
                }
                was_prompt = &mut present => {
                    if was_prompt {
                        log_talk_end(
                            "reading",
                            "double_press_unlocked",
                            "finished",
                            reading_started.elapsed(),
                        );
                    }
                    break TurnExit::Ended;
                }
            }
        };
        drop(read_aloud_pause);
        if exit == TurnExit::Replaced {
            return TurnExit::Replaced;
        }
        device.report_kiosk_talk_state_for(talk_owner, false, Some(pressed_ms));
        if stopped_during_answer {
            device.clear_talk_for(talk_owner);
            return TurnExit::Ended;
        }
        // Keep the answer/notice visible until the person ends it via Stop/Power/new press,
        // call, lock, or a bounded grace elapses (so a missing/crashed page never strands Talk).
        let final_state = device
            .talk()
            .map_or(LockTalkState::Answered, |talk| talk.state);
        let dismiss_grace = tokio::time::sleep(unlocked_talk_terminal_grace(final_state));
        tokio::pin!(dismiss_grace);
        let dismiss_call = self.call_opens();
        tokio::pin!(dismiss_call);
        loop {
            let sig = *signal.borrow_and_update();
            if sig.pending_press(pressed_ms).is_some() {
                return TurnExit::Replaced;
            }
            if sig.ended_up_to > seen_ended_up_to && sig.ended_talk(pressed_ms) {
                device.clear_talk_for(talk_owner);
                return TurnExit::Ended;
            }
            tokio::select! {
                biased;
                () = &mut dismiss_call => {
                    device.clear_talk_for(talk_owner);
                    return TurnExit::Ended;
                }
                () = &mut locked_in_between => {
                    device.clear_talk_for(talk_owner);
                    return TurnExit::Ended;
                }
                changed = signal.changed() => {
                    if changed.is_err() {
                        device.clear_talk_for(talk_owner);
                        return TurnExit::Ended;
                    }
                }
                () = &mut dismiss_grace => {
                    device.clear_talk_for(talk_owner);
                    return TurnExit::Ended;
                }
            }
        }
    }

    /// Half 1 (LISTENING) for manual-stop double-press (locked or unlocked): captures PCM & live
    /// preview and drops `pw-record` before returning `FinishSource`.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[allow(clippy::too_many_arguments)]
    async fn capture_manual_talk(
        &self,
        agent: &str,
        locked_start: bool,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        handoff: Option<(Box<dyn tokio::io::AsyncRead + Send + Unpin>, Vec<u8>)>,
        finish_rx: tokio::sync::oneshot::Receiver<()>,
        external_end_reason: Arc<StdMutex<Option<ListenEndReason>>>,
        talk_owner: TalkDisplayToken,
    ) -> FinishSource {
        use crate::voice::press_to_talk::{capture_manual_stop, record};
        use crate::voice::wake_word::PreRollAudio;
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        #[cfg(test)]
        let test_transcriber = TEST_TRANSCRIBER_OVERRIDE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        #[cfg(test)]
        let has_model = test_transcriber.is_some() || dictation.model_ready();
        #[cfg(not(test))]
        let has_model = dictation.model_ready();
        if !has_model {
            return FinishSource::Ready(named(LockTalk::new(LockTalkState::NoSpeechModel)));
        }
        let audio: Box<dyn tokio::io::AsyncRead + Send + Unpin> = match handoff {
            Some((recorder, pre_roll)) => {
                let raw_len = pre_roll.len();
                let trimmed = trim_leading_silence_pre_roll(pre_roll);
                crate::logging::info_with_fields(
                    "voice.press_to_talk",
                    "reused live wake-word microphone for locked double-press",
                    serde_json::json!({
                        "pre_roll_bytes": trimmed.len(),
                        "pre_roll_raw_bytes": raw_len,
                    }),
                );
                Box::new(PreRollAudio::new(trimmed, recorder))
            }
            None => {
                let Some(Ok(recorder)) = device
                    .sound_tool("pw-record")
                    .map(|(recorder, runtime_dir)| record(&recorder, &runtime_dir))
                else {
                    return FinishSource::Ready(named(LockTalk::new(LockTalkState::NoMicrophone)));
                };
                Box::new(recorder)
            }
        };
        let owner = self.kernel_owner_user_id();
        let owner_filter = locked_start
            .then(|| {
                self.owned
                    .calls
                    .owner_voice()
                    .and_then(|ov| ov.check_for_dictation_filter(&owner))
            })
            .flatten();
        #[cfg(test)]
        let transcriber: Arc<dyn crate::calls::CallTranscriber> =
            test_transcriber.unwrap_or_else(|| {
                Arc::new(crate::calls::LocalCallTranscriber::for_phone_call(
                    dictation, &owner,
                ))
            });
        #[cfg(not(test))]
        let transcriber: Arc<dyn crate::calls::CallTranscriber> = Arc::new(
            crate::calls::LocalCallTranscriber::for_phone_call(dictation, &owner),
        );
        let state_dev = self.device_services_arc();
        self.load_speech(voice.clone(), move || state_dev.is_locked() == locked_start);
        let show = |talk| {
            if locked_start || !device.is_locked() {
                device.show_talk_for(talk_owner, Some(named(talk)));
            }
        };
        FinishSource::Manual(Box::new(
            capture_manual_stop(
                FinishableAudio::new(audio, finish_rx),
                transcriber,
                voice,
                owner_filter,
                Some(external_end_reason),
                show,
            )
            .await,
        ))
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

    /// Half 1 (LISTENING) for hands-free `"Hey phone"` (`AutoEnd`): captures PCM & early decode
    /// and drops the recorder before returning `FinishSource` (F5, `cal1` 1023255 Line 3).
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn capture_auto_end_on_lock_screen<S: tokio::io::AsyncRead + Unpin>(
        &self,
        agent: &str,
        recorder: S,
        voice: Option<Arc<dyn crate::calls::caller_voice::CallerVoiceCheck>>,
        initial_noise_floor_dbfs: Option<f32>,
        external_end_reason: Option<Arc<StdMutex<Option<ListenEndReason>>>>,
        talk_owner: TalkDisplayToken,
    ) -> FinishSource {
        use crate::voice::press_to_talk::capture_auto_end;
        let device = self.device_services();
        let named = |talk| LockTalk {
            agent: agent.to_owned(),
            ..talk
        };
        let dictation = self.dictation_service();
        if !dictation.model_ready() {
            return FinishSource::Ready(named(LockTalk::new(LockTalkState::NoSpeechModel)));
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
        let show = |talk| device.show_talk_for(talk_owner, Some(named(talk)));
        FinishSource::AutoEnd(Box::new(
            capture_auto_end(
                recorder,
                transcriber,
                voice,
                owner_filter,
                initial_noise_floor_dbfs,
                external_end_reason,
                show,
            )
            .await,
        ))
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
            attachment_id,
            agent_id,
            words,
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(if guarded {
            SPOKEN_WHILE_LOCKED
        } else {
            SPOKEN_ANSWER_BRIEF
        });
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
        talk_owner: TalkDisplayToken,
    ) {
        let device = self.device_services();
        let show = |state| {
            if device.is_locked() {
                device.show_talk_for(
                    talk_owner,
                    Some(LockTalk {
                        words: words.to_owned(),
                        agent: name.to_owned(),
                        answer: line.to_owned(),
                        ..LockTalk::new(state)
                    }),
                );
            }
        };
        show(LockTalkState::Answering);
        self.speak_locked_notice_aloud(owner, line).await;
        show(final_state);
    }

    /// Pre-starts `pw-play` at the expected sample rate once a spoken question has been accepted,
    /// hiding player startup latency behind model thinking without opening audio while recording.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) fn prestart_talk_speaker(
        &self,
        owner: &str,
    ) -> Option<(crate::voice::press_to_talk::Speaker, u32)> {
        let rate = self.owned.voice.expected_sample_rate_hz(owner)?;
        let (player, runtime_dir) = self.device_services().sound_tool("pw-play")?;
        let speaker =
            crate::voice::press_to_talk::Speaker::start(&player, &runtime_dir, rate).ok()?;
        Some((speaker, rate))
    }

    /// Says each sentence with the person's voice service, or with the phone's own voice when that fails. Without any,
    /// the answer is only shown.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn say_sentences(
        &self,
        owner: &str,
        sentences: tokio::sync::mpsc::UnboundedReceiver<String>,
        asked: std::time::Instant,
    ) -> AnswerVoice {
        self.say_sentences_with_speaker(owner, sentences, asked, None)
            .await
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub(super) async fn say_sentences_with_speaker(
        &self,
        owner: &str,
        mut sentences: tokio::sync::mpsc::UnboundedReceiver<String>,
        asked: std::time::Instant,
        mut speaker: Option<(crate::voice::press_to_talk::Speaker, u32)>,
    ) -> AnswerVoice {
        let mut clock = PlayoutClock::default();
        let mut voice = AnswerVoice::default();
        let mut logged_first_sound = false;
        let mut pending = std::collections::VecDeque::<(String, std::time::Duration)>::new();
        let mut prefetched: Option<PrefetchedCloud> = None;

        while let Some((sentence, text_ready)) = match pending.pop_front() {
            Some(queued) => Some(queued),
            None => sentences
                .recv()
                .await
                .map(|sentence| (sentence, asked.elapsed())),
        } {
            while let Ok(next) = sentences.try_recv() {
                pending.push_back((next, asked.elapsed()));
            }
            let matched_prefetch = prefetched.take().filter(|item| item.sentence() == sentence);

            if let Err(error) = self
                .say_sentence_streaming(
                    owner,
                    &sentence,
                    matched_prefetch,
                    &mut voice,
                    &mut speaker,
                    &mut clock,
                    asked,
                    text_ready,
                    &mut logged_first_sound,
                    &mut sentences,
                    &mut pending,
                    &mut prefetched,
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
        drop(prefetched);
        if let Some((speaker, _)) = speaker {
            if speaker.has_spoken() {
                speaker.finish().await;
            }
        }
        voice
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    #[allow(clippy::too_many_arguments)]
    async fn say_sentence_streaming(
        &self,
        owner: &str,
        sentence: &str,
        prefetched_current: Option<PrefetchedCloud>,
        answer: &mut AnswerVoice,
        speaker: &mut Option<(crate::voice::press_to_talk::Speaker, u32)>,
        clock: &mut PlayoutClock,
        asked: std::time::Instant,
        text_ready: std::time::Duration,
        logged_first_sound: &mut bool,
        sentences: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
        pending: &mut std::collections::VecDeque<(String, std::time::Duration)>,
        prefetched_next: &mut Option<PrefetchedCloud>,
    ) -> Result<(), crate::error::DaemonError> {
        let voice = &self.owned.voice;
        let vault = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;

        struct PipeWireOutput<'a> {
            runtime: &'a KernelRuntimeState,
            speaker: &'a mut Option<(crate::voice::press_to_talk::Speaker, u32)>,
        }
        impl AnswerAudioOutput for PipeWireOutput<'_> {
            type Sink = crate::voice::press_to_talk::Speaker;

            fn sink_for_rate<'a>(
                &'a mut self,
                rate: u32,
            ) -> crate::voice::answer_voice::AnswerSinkFuture<'a, Self::Sink> {
                Box::pin(async move {
                    let failed = |error: std::io::Error| {
                        crate::voice::refuse("voice_playback_failed", &error.to_string(), true)
                    };
                    let changed = self
                        .speaker
                        .as_ref()
                        .is_none_or(|(_, known)| *known != rate);
                    if changed {
                        if let Some((before, _)) = self.speaker.take() {
                            if before.has_spoken() {
                                before.finish().await;
                            }
                        }
                        let (player, runtime_dir) = self
                            .runtime
                            .device_services()
                            .sound_tool("pw-play")
                            .ok_or_else(|| failed(std::io::ErrorKind::NotFound.into()))?;
                        let new = crate::voice::press_to_talk::Speaker::start(
                            &player,
                            &runtime_dir,
                            rate,
                        )
                        .map_err(failed)?;
                        *self.speaker = Some((new, rate));
                    }
                    let (active, _) = self.speaker.as_mut().expect("speaker ensured");
                    Ok((active, changed))
                })
            }
        }

        let mut output = PipeWireOutput {
            runtime: self,
            speaker,
        };
        let interrupted = answer
            .speak_sentence(
                voice,
                owner,
                sentence,
                vault.clone(),
                prefetched_current,
                &mut output,
                clock,
                || {
                    if !*logged_first_sound {
                        *logged_first_sound = true;
                        let ms = |time: std::time::Duration| {
                            u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
                        };
                        let first_sentence_ms = ms(text_ready);
                        let first_sound_ms = ms(asked.elapsed());
                        crate::logging::info_with_fields(
                            "voice.press_to_talk",
                            "the locked phone answers",
                            serde_json::json!({
                                "first_sentence_ms": first_sentence_ms,
                                "first_sound_ms": first_sound_ms,
                                "sentence_to_first_sound_ms": first_sound_ms.saturating_sub(first_sentence_ms),
                            }),
                        );
                    }
                },
                |can_prefetch| {
                    while let Ok(next) = sentences.try_recv() {
                        pending.push_back((next, asked.elapsed()));
                    }
                    if can_prefetch && prefetched_next.is_none() {
                        if let Some((next_sentence, _)) = pending.front() {
                            *prefetched_next =
                                PrefetchedCloud::start(voice, owner, next_sentence, vault.clone());
                        }
                    }
                },
            )
            .await?;
        if interrupted {
            // Drop any in-flight cloud prefetch for N+1; its text remains at `pending.front()`
            // so the next iteration speaks it with the loaded local voice without losing it.
            *prefetched_next = None;
        }
        Ok(())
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

    #[test]
    fn row_3150_stop_source_maps_to_expected_end_reason() {
        use crate::device::TalkStopSource;
        use crate::voice::press_to_talk::ListenEndReason;

        assert_eq!(
            super::stop_source_to_end_reason(TalkStopSource::Power),
            ListenEndReason::Power
        );
        assert_eq!(
            super::stop_source_to_end_reason(TalkStopSource::Button),
            ListenEndReason::Stop
        );
        assert_eq!(
            super::stop_source_to_end_reason(TalkStopSource::DarkScreen),
            ListenEndReason::Cancelled
        );
    }

    #[tokio::test]
    async fn row_3150_external_lock_drops_recorder_and_releases_mic_guard_before_unlock_wait() {
        use crate::device::TalkKeySignal;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex as StdMutex};

        struct DropRecorder(Arc<AtomicBool>);
        impl Drop for DropRecorder {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let mic_owner = tokio::sync::Mutex::new(());
        let recorder_dropped = Arc::new(AtomicBool::new(false));
        let recorder_flag = Arc::clone(&recorder_dropped);
        let (lock_tx, mut lock_rx) = tokio::sync::watch::channel(false);
        let (_sig_tx, mut signal) = tokio::sync::watch::channel(TalkKeySignal {
            newest_press: Some(1_000),
            ..TalkKeySignal::default()
        });
        let (finish_tx, _finish_rx) = tokio::sync::oneshot::channel();
        let mut finish_tx = Some(finish_tx);
        let external_end_reason = Arc::new(StdMutex::new(None));

        let locked_in_between = async move {
            let _ = lock_rx.wait_for(|locked| *locked).await;
        };
        let listen = async {
            let _guard = mic_owner.lock().await;
            let _recorder = DropRecorder(recorder_flag);
            // Trigger external lock once recorder and mic_owner are actively held.
            lock_tx.send_replace(true);
            std::future::pending::<()>().await
        };

        let outcome = super::race_unlocked_listen(
            listen,
            locked_in_between,
            std::future::pending::<()>(),
            &mut signal,
            1_000,
            &mut finish_tx,
            &external_end_reason,
        )
        .await;

        assert!(matches!(
            outcome,
            super::UnlockedListenOutcome::LockedInBetween
        ));
        assert!(
            recorder_dropped.load(Ordering::SeqCst),
            "recorder must be dropped immediately when external lock interrupts unlocked listening"
        );
        assert!(
            mic_owner.try_lock().is_ok(),
            "shared microphone mutex must be released immediately before any WaitsForUnlock wait"
        );
    }

    struct DelayedWordTranscriber {
        words: &'static str,
        delay: std::time::Duration,
    }

    impl crate::calls::CallTranscriber for DelayedWordTranscriber {
        fn early_decode(&self) -> bool {
            false
        }

        fn transcribe_16khz_pcm<'a>(
            &'a self,
            _sound: &'a [u8],
        ) -> crate::calls::CallFuture<'a, String> {
            let words = self.words.to_owned();
            let delay = self.delay;
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Ok(words)
            })
        }
    }

    struct TalkStateFixture {
        _dir: crate::test_support::TestTempDir,
        state: std::sync::Arc<super::KernelRuntimeState>,
        owner: String,
        agent: super::TalkAgent,
    }

    impl TalkStateFixture {
        fn new(label: &str) -> Self {
            use crate::app::KernelSessionService;
            use crate::config::DaemonConfig;
            use crate::session::CreateSessionRequest;
            use crate::DaemonApp;

            let dir = crate::test_support::TestTempDir::new(label);
            let path = dir.path().to_path_buf();
            let worktree = path.join("work");
            std::fs::create_dir_all(&worktree).unwrap();
            let mut config =
                DaemonConfig::for_tests().with_session_history_root(path.join("history"));
            config.user_config.state.path = Some(path.join("kernel.sqlite").display().to_string());
            config.user_config.history.operational.path =
                Some(path.join("operational.sqlite").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(path.join("artifacts").display().to_string());
            config.user_config.artifacts.operational.index_path =
                Some(path.join("artifact-index.sqlite").display().to_string());

            let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
            let (session, _default_agent) = KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    format!("ws-{label}"),
                    worktree.to_string_lossy(),
                ))
                .expect("session should create");
            let agent = KernelSessionService::new(&mut app)
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    session.id(),
                    "dev-stub",
                ))
                .expect("dev-stub agent should spawn");
            let _attachment = KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::for_user(
                    session.id(),
                    format!("client-{label}"),
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                    session.owner_user_id(),
                ))
                .expect("attach should succeed");
            let owner = session.owner_user_id().to_owned();

            let config_proj = app.config_projection_store();
            let sessions = app.session_state_store();
            let agents = app.agents().clone();
            let attachments = app.attachments().clone();
            let providers = app.providers().clone();
            let tracking = app.provider_process_tracking_store();
            let slices = app.slices();
            let projection = app.session_state_projection_store();
            let runs = app.provider_run_projection_store();
            let history = app.operational_history_store();
            let durable = app.durable_state_store();
            let prompts = app.prompt_state_owner();
            let turns = app.active_turn_store();
            let activity = app.prompt_activity_store();
            let claims = app.prompt_workspace_claim_store();
            let outputs = app.structured_output_record_store();
            let terminal = app.terminal_stream_store();
            let workflow = app.workflow_design_event_store();
            let meta = app.metaagent_event_store();
            let workspace = app.workspace_coordinator();
            let state = std::sync::Arc::new(super::KernelRuntimeState::new_with_owned_state(
                std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                config_proj,
                sessions,
                agents,
                attachments,
                providers,
                tracking,
                slices,
                projection,
                runs,
                history,
                durable,
                prompts,
                turns,
                activity,
                claims,
                outputs,
                terminal,
                workflow,
                meta,
                workspace,
            ));
            Self {
                _dir: dir,
                state,
                owner,
                agent: super::TalkAgent {
                    session_id: session.id().to_owned(),
                    agent_id: agent.id().to_owned(),
                    name: "Assistant".to_owned(),
                },
            }
        }

        fn delivered_prompts(&self) -> Vec<String> {
            let session = self
                .state
                .owned
                .session_store
                .get_session(&self.agent.session_id)
                .expect("session exists");
            let mut out = Vec::new();
            if let Some(active) = session.active_prompt_for_agent(&self.agent.agent_id) {
                out.push(active.prompt().to_owned());
            }
            if let Some(queued) = session.queued_prompts_for_agent(&self.agent.agent_id) {
                for item in queued {
                    out.push(item.prompt().to_owned());
                }
            }
            out
        }

        fn clone_focus(&self) -> super::TalkFocus {
            super::TalkFocus::Local(super::TalkAgent {
                session_id: self.agent.session_id.clone(),
                agent_id: self.agent.agent_id.clone(),
                name: self.agent.name.clone(),
            })
        }
    }

    async fn capture_short_speech(
        words: &'static str,
        delay: std::time::Duration,
    ) -> crate::voice::press_to_talk::CapturedManualTalk {
        use tokio::io::AsyncWriteExt as _;
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            // 200 ms quiet room (-58 dBFS) + 600 ms speech (-17 dBFS) then EOF (Power stop).
            let mut quiet = Vec::with_capacity(640);
            for i in 0..320 {
                let sample = ((i as f32 * 0.13).sin() * 40.0) as i16;
                quiet.extend_from_slice(&sample.to_le_bytes());
            }
            for _ in 0..10 {
                let _ = writer.write_all(&quiet).await;
            }
            let mut voiced = Vec::with_capacity(640);
            for i in 0..320 {
                let sample = ((i as f32 * 0.25).sin() * 6000.0) as i16;
                voiced.extend_from_slice(&sample.to_le_bytes());
            }
            for _ in 0..30 {
                let _ = writer.write_all(&voiced).await;
            }
            drop(writer);
        });
        let stt: std::sync::Arc<dyn crate::calls::CallTranscriber> =
            std::sync::Arc::new(DelayedWordTranscriber { words, delay });
        crate::voice::press_to_talk::capture_manual_stop(reader, stt, None, None, None, |_| {})
            .await
    }

    /// ROW3150_FINISH_SHAPE.md test a: Talk 1 ends with a slow finish (0.35 s, 1 s, 3 s, 12 s);
    /// Talk 2 takes mic & screen AT ONCE without waiting for Talk 1, and both prompts arrive at
    /// the agent in exact FIFO order `[T1, T2]`, each once.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_a_new_press_at_0_35s_1s_3s_12s_listens_at_once_and_delivers_fifo() {
        use crate::local::{LockTalk, LockTalkState};
        use std::sync::Arc;
        use std::time::Duration;

        for slow_ms in [350_u64, 1_000, 3_000, 12_000] {
            let f = TalkStateFixture::new(&format!("r3150-shape-a-{slow_ms}"));
            let device = f.state.device_services_arc();
            let mic_owner = tokio::sync::Mutex::new(());
            let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
            let worker_state = Arc::clone(&f.state);
            let worker = tokio::spawn(async move {
                worker_state.run_finish_worker(finish_rx).await;
            });

            // Talk 1: captures under mic_owner, drops mic immediately, enqueues slow FinishJob.
            let t1_owner = device.claim_talk_display();
            let cap1 = {
                let _mic = mic_owner.lock().await;
                capture_short_speech("first slow message", Duration::from_millis(slow_ms)).await
            };
            let (r1_tx, r1_rx) = tokio::sync::oneshot::channel();
            finish_tx
                .send(super::FinishJob {
                    source: super::FinishSource::Manual(Box::new(cap1)),
                    owner: f.owner.clone(),
                    focus: f.clone_focus(),
                    agent_name: "Assistant".into(),
                    started_locked: false,
                    reply_tx: r1_tx,
                    _finishing_guard: device.begin_finishing_talk(),
                })
                .unwrap();

            // Talk 2 arrives immediately while Talk 1 is still finishing: takes mic & screen AT ONCE!
            assert!(
                mic_owner.try_lock().is_ok(),
                "slow={slow_ms}ms: mic_owner must be free immediately for Talk 2"
            );
            let t2_owner = device.claim_talk_display();
            device.show_talk_for(
                t2_owner,
                Some(LockTalk {
                    words: "second live".into(),
                    agent: "Assistant".into(),
                    ..LockTalk::new(LockTalkState::Listening)
                }),
            );
            // Talk 1 lost screen ownership; its old token cannot overwrite Talk 2.
            device.show_talk_for(t1_owner, Some(LockTalk::new(LockTalkState::Thinking)));
            assert_eq!(
                device.talk().map(|t| (t.state, t.words)),
                Some((LockTalkState::Listening, "second live".into())),
                "slow={slow_ms}ms: Talk 2 must own screen immediately without Talk 1 overwriting"
            );
            // Drop r1_rx (Talk 1's presentation cancelled by Talk 2's press).
            drop(r1_rx);

            // Talk 2 finishes fast (50 ms) and enters the same FIFO queue AFTER Talk 1.
            let cap2 = {
                let _mic = mic_owner.lock().await;
                capture_short_speech("second quick message", Duration::from_millis(50)).await
            };
            let (r2_tx, r2_rx) = tokio::sync::oneshot::channel();
            finish_tx
                .send(super::FinishJob {
                    source: super::FinishSource::Manual(Box::new(cap2)),
                    owner: f.owner.clone(),
                    focus: f.clone_focus(),
                    agent_name: "Assistant".into(),
                    started_locked: false,
                    reply_tx: r2_tx,
                    _finishing_guard: device.begin_finishing_talk(),
                })
                .unwrap();

            let finished2 = r2_rx.await.expect("Talk 2 finishes");
            assert!(matches!(finished2, super::FinishedTurn::LocalReady { .. }));
            assert_eq!(
                f.delivered_prompts(),
                vec![
                    "first slow message".to_owned(),
                    "second quick message".to_owned(),
                ],
                "slow={slow_ms}ms: both messages must arrive in exact FIFO order, each once"
            );

            drop(finish_tx);
            let _ = worker.await;
        }
    }

    /// ROW3150_FINISH_SHAPE.md test b: Talk 2 ended by Power while Talk 1 finished in background
    /// reports `active: false`, clears `talk_in_progress`, and allows auto-lock normally.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_b_second_talk_ended_by_power_clears_state_and_allows_auto_lock() {
        use crate::local::{DeviceCommand, DevicePin, LockCommand, LockTalk, LockTalkState};

        let f = TalkStateFixture::new("r3150-shape-b");
        let device = f.state.device_services_arc();
        device.set_own_screen_for_test();
        device
            .handle(DeviceCommand::Lock(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        assert!(!device.is_locked());

        let t2_owner = device.claim_talk_display();
        device.report_kiosk_talk_state_for(t2_owner, true, Some(2_000));
        device.show_talk_for(t2_owner, Some(LockTalk::new(LockTalkState::Listening)));
        assert!(device.talk_in_progress());
        assert!(
            !device.lock_from_auto_timer().await,
            "auto-lock must wait while Talk 2 is actively listening"
        );

        // Talk 2 ends by Power: clears card and reports inactive.
        device.clear_talk_for(t2_owner);
        device.report_kiosk_talk_state_for(t2_owner, false, Some(2_000));
        assert!(!device.talk_in_progress());
        assert!(
            device.lock_from_auto_timer().await,
            "after Talk 2 ends by Power, auto-lock must lock normally"
        );
        assert!(device.is_locked());
    }

    /// ROW3150_FINISH_SHAPE.md test c: three presses in a row `[T1, T2, T3]` with slow finishes
    /// deliver all three prompts to the agent in exact FIFO order without blocking mic/screen.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_c_three_presses_in_a_row_deliver_all_three_in_order() {
        use std::sync::Arc;
        use std::time::Duration;

        let f = TalkStateFixture::new("r3150-shape-c");
        let device = f.state.device_services_arc();
        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        let mut last_rx = None;
        for (words, ms) in [
            ("press one slow", 6_000_u64),
            ("press two medium", 2_000),
            ("press three fast", 50),
        ] {
            let cap = capture_short_speech(words, Duration::from_millis(ms)).await;
            let (tx, rx) = tokio::sync::oneshot::channel();
            finish_tx
                .send(super::FinishJob {
                    source: super::FinishSource::Manual(Box::new(cap)),
                    owner: f.owner.clone(),
                    focus: f.clone_focus(),
                    agent_name: "Assistant".into(),
                    started_locked: false,
                    reply_tx: tx,
                    _finishing_guard: device.begin_finishing_talk(),
                })
                .unwrap();
            last_rx = Some(rx);
        }

        let last = last_rx.unwrap().await.expect("third talk finishes");
        assert!(matches!(last, super::FinishedTurn::LocalReady { .. }));
        assert_eq!(
            f.delivered_prompts(),
            vec![
                "press one slow".to_owned(),
                "press two medium".to_owned(),
                "press three fast".to_owned(),
            ]
        );
        drop(finish_tx);
        let _ = worker.await;
    }

    /// ROW3150_FINISH_SHAPE.md test d: an incoming call opens during FINISHING -> Talk 1's words
    /// are STILL delivered to the agent while the turn's presentation/voice is cancelled at once.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_d_call_during_finish_still_sends_words_without_speaking() {
        use std::sync::Arc;
        use std::time::Duration;

        let f = TalkStateFixture::new("r3150-shape-d");
        let device = f.state.device_services_arc();
        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        let cap = capture_short_speech("call opened during finish", Duration::from_secs(4)).await;
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        finish_tx
            .send(super::FinishJob {
                source: super::FinishSource::Manual(Box::new(cap)),
                owner: f.owner.clone(),
                focus: f.clone_focus(),
                agent_name: "Assistant".into(),
                started_locked: false,
                reply_tx,
                _finishing_guard: device.begin_finishing_talk(),
            })
            .unwrap();

        // Simulate incoming call cancelling the turn's presentation future after 100 ms:
        // `reply_rx` is dropped so nothing is ever drawn or spoken over the call.
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(reply_rx);

        // Close queue and await worker: Talk 1's words STILL finish and deliver to the agent!
        drop(finish_tx);
        worker.await.expect("worker exits cleanly");
        assert_eq!(
            f.delivered_prompts(),
            vec!["call opened during finish".to_owned()],
            "call during FINISHING must not drop the finished words"
        );
        assert!(
            device.talk().is_none(),
            "background finish after call must never draw on screen"
        );
    }

    /// ROW3150_FINISH_SHAPE.md test e (cal1 #4 & #6): remote focus captured at talk start is kept
    /// even if the user later changes focus, and a failed/finished remote handoff returns from
    /// `execute_finish_job` immediately without stalling the FIFO queue for Talk 2.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_e_remote_target_kept_and_queue_never_stalls_for_talk2() {
        use crate::local::{DeviceCommand, LockCommand, LockTalk, LockTalkAgent, LockTalkState};
        use std::sync::Arc;

        let f = TalkStateFixture::new("r3150-shape-e");
        let device = f.state.device_services_arc();
        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        // Focus was a remote agent when Talk 1 started; then user switched focus to local before finish.
        let remote = LockTalkAgent {
            kernel_id: Some("remote-peer-box".into()),
            session_id: "remote-room".into(),
            agent_id: "remote-agent".into(),
            name: Some("RemoteBox".into()),
            follows_default: Some(false),
        };
        device
            .handle(DeviceCommand::Lock(LockCommand::TalkTo {
                agent: Some(remote.clone()),
            }))
            .await
            .unwrap();
        let captured_focus = f.state.talk_focus(&f.owner);
        assert!(matches!(captured_focus, super::TalkFocus::Remote(_)));
        device
            .handle(DeviceCommand::Lock(LockCommand::TalkTo { agent: None }))
            .await
            .unwrap();

        let (r1_tx, r1_rx) = tokio::sync::oneshot::channel();
        finish_tx
            .send(super::FinishJob {
                source: super::FinishSource::Ready(LockTalk {
                    words: "for remote peer".into(),
                    agent: "RemoteBox".into(),
                    ..LockTalk::new(LockTalkState::Heard)
                }),
                owner: f.owner.clone(),
                focus: captured_focus,
                agent_name: "RemoteBox".into(),
                started_locked: false,
                reply_tx: r1_tx,
                _finishing_guard: device.begin_finishing_talk(),
            })
            .unwrap();

        let (r2_tx, r2_rx) = tokio::sync::oneshot::channel();
        finish_tx
            .send(super::FinishJob {
                source: super::FinishSource::Ready(LockTalk {
                    words: "for local assistant".into(),
                    agent: "Assistant".into(),
                    ..LockTalk::new(LockTalkState::Heard)
                }),
                owner: f.owner.clone(),
                focus: f.clone_focus(),
                agent_name: "Assistant".into(),
                started_locked: false,
                reply_tx: r2_tx,
                _finishing_guard: device.begin_finishing_talk(),
            })
            .unwrap();

        let res1 = r1_rx.await.expect("remote job completes");
        match res1 {
            super::FinishedTurn::RemoteFailed { target, .. } => {
                assert_eq!(
                    target.kernel_id.as_deref(),
                    Some("remote-peer-box"),
                    "must keep remote target from talk start even after focus changed"
                );
            }
            _ => panic!("expected RemoteFailed on offline remote peer"),
        }
        let res2 = r2_rx.await.expect("local Talk 2 completes right after");
        assert!(matches!(res2, super::FinishedTurn::LocalReady { .. }));
        assert_eq!(
            f.delivered_prompts(),
            vec!["for local assistant".to_owned()]
        );

        drop(finish_tx);
        let _ = worker.await;
    }

    /// orch21 1014784: 20x consecutive slow Talk 1 + short Talk 2 (plus interleaved "Hey phone"
    /// Ready talks) prove 100% strict FIFO arrival with zero overtaking.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_orch21_20x_slow_talk1_short_talk2_strict_fifo() {
        use crate::local::{LockTalk, LockTalkState};
        use std::sync::Arc;
        use std::time::Duration;

        let f = TalkStateFixture::new("r3150-shape-fifo20");
        let device = f.state.device_services_arc();
        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        let mut expected = Vec::with_capacity(40);
        let mut last_rx = None;
        for round in 1..=20 {
            let slow_text: &'static str = Box::leak(format!("r{round:02}_slow").into_boxed_str());
            let fast_text = format!("r{round:02}_fast");
            let cap_slow = capture_short_speech(slow_text, Duration::from_secs(3)).await;
            let (tx1, _rx1) = tokio::sync::oneshot::channel();
            finish_tx
                .send(super::FinishJob {
                    source: super::FinishSource::Manual(Box::new(cap_slow)),
                    owner: f.owner.clone(),
                    focus: f.clone_focus(),
                    agent_name: "Assistant".into(),
                    started_locked: false,
                    reply_tx: tx1,
                    _finishing_guard: device.begin_finishing_talk(),
                })
                .unwrap();
            expected.push(slow_text.to_owned());

            // Short Talk 2 (instant Ready, like a brief talk or "Hey phone") queued right behind.
            let (tx2, rx2) = tokio::sync::oneshot::channel();
            finish_tx
                .send(super::FinishJob {
                    source: super::FinishSource::Ready(LockTalk {
                        words: fast_text.clone(),
                        agent: "Assistant".into(),
                        ..LockTalk::new(LockTalkState::Heard)
                    }),
                    owner: f.owner.clone(),
                    focus: f.clone_focus(),
                    agent_name: "Assistant".into(),
                    started_locked: false,
                    reply_tx: tx2,
                    _finishing_guard: device.begin_finishing_talk(),
                })
                .unwrap();
            expected.push(fast_text);
            last_rx = Some(rx2);
        }

        let _ = last_rx.unwrap().await.expect("40th talk finishes");
        assert_eq!(
            f.delivered_prompts(),
            expected,
            "all 40 messages (20x slow+short pairs) must arrive in strict FIFO order"
        );
        drop(finish_tx);
        let _ = worker.await;
    }

    /// orch21 1014784 #1: Talk ended on the OPEN phone, then phone locks before FINISHING
    /// completes -> prompt is STILL sent at once (no voice check afterwards, no WaitsForUnlock,
    /// queue never stalls), while `present_finished_turn` shows NOTHING private on locked screen.
    #[tokio::test(start_paused = true)]
    async fn r3150_shape_orch21_lock_after_open_end_sends_at_once_without_showing_on_locked_screen()
    {
        use crate::local::{DeviceCommand, DevicePin, LockCommand};
        use std::sync::Arc;
        use std::time::Duration;

        let f = TalkStateFixture::new("r3150-shape-lock-after-end");
        let device = f.state.device_services_arc();
        device
            .handle(DeviceCommand::Lock(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        assert!(!device.is_locked());

        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        let cap = capture_short_speech("ended while unlocked", Duration::from_secs(2)).await;
        let talk_owner = device.claim_talk_display();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        finish_tx
            .send(super::FinishJob {
                source: super::FinishSource::Manual(Box::new(cap)),
                owner: f.owner.clone(),
                focus: f.clone_focus(),
                agent_name: "Assistant".into(),
                started_locked: false,
                reply_tx,
                _finishing_guard: device.begin_finishing_talk(),
            })
            .unwrap();

        // Phone locks right after listening ended!
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        assert!(device.is_locked());

        // Worker still finishes and sends the prompt at once without waiting for unlock.
        let finished = reply_rx.await.expect("worker finishes even after lock");
        assert!(matches!(finished, super::FinishedTurn::LocalReady { .. }));
        assert_eq!(
            f.delivered_prompts(),
            vec!["ended while unlocked".to_owned()],
            "open-ended talk must send at once even if phone locks afterwards"
        );

        // Presenting on the now-locked screen must show NOTHING private (`may_present() == false`).
        let _ = f
            .state
            .present_finished_turn(&f.owner, finished, false, talk_owner)
            .await;
        assert!(
            device.talk().is_none(),
            "nothing private may be shown on the locked screen after lock-after-end"
        );

        drop(finish_tx);
        let _ = worker.await;
    }

    /// cal1 1014670 #7: `speech_rest` stays `InUse` while a background `FinishJob` is in flight
    /// even when no card is on screen, releasing only once the finish completes.
    #[test]
    fn r3150_shape_cal1_speech_rest_stays_in_use_during_background_finish() {
        let dir = crate::test_support::TestTempDir::new("r3150-shape-speech-rest");
        let device = crate::device::DeviceServices::new(
            crate::device::DeviceEnvironment::without_buses(dir.path()),
        );
        assert!(device.talk().is_none());
        assert_eq!(device.speech_rest(false), crate::speech_rest::Rest::Soon);

        let guard = device.begin_finishing_talk();
        assert!(device.talk().is_none());
        assert_eq!(
            device.speech_rest(false),
            crate::speech_rest::Rest::InUse,
            "background finish without a card must keep speech models InUse"
        );
        drop(guard);
        assert_eq!(device.speech_rest(false), crate::speech_rest::Rest::Soon);
    }

    /// cal1 1022357 #1 & orch21 1022389 #1: when a talk started LOCKED and the person unlocks
    /// BEFORE the first reply piece OR BETWEEN two reply pieces, drawing stops on the lock screen
    /// (`may_draw() == false`) while `present_finished_turn` keeps reading & speaking ALL pieces
    /// to the end (`may_speak() == true`).
    #[tokio::test]
    async fn r3150_cal1_p1_unlock_before_first_piece_and_between_pieces_speaks_all_pieces() {
        use crate::local::{DeviceCommand, DevicePin, LockCommand};
        use std::sync::Arc;
        use std::time::Duration;

        for (label, unlock_before_first) in [
            ("unlock_before_first_piece", true),
            ("unlock_between_pieces", false),
        ] {
            let f = TalkStateFixture::new(&format!("r3150-cal1-p1-{label}"));
            let device = f.state.device_services_arc();
            device
                .handle(DeviceCommand::Lock(LockCommand::SetPin {
                    current_pin: None,
                    new_pin: DevicePin::new("1234"),
                }))
                .await
                .unwrap();
            device
                .handle(DeviceCommand::Lock(LockCommand::Lock))
                .await
                .unwrap();
            assert!(device.is_locked());

            let mut reply = f.state.follow_reply(&f.agent);
            let prompt_id = f
                .state
                .ask_spoken(&f.owner, &f.agent, "read me both sentences")
                .await
                .unwrap();
            reply.prompt_id = prompt_id.clone();

            let (sentences_tx, mut sentences_rx) = tokio::sync::mpsc::unbounded_channel();
            let state_for_emit = Arc::clone(&f.state);
            let device_for_unlock = Arc::clone(&device);
            let session_id = f.agent.session_id.clone();
            let agent_id = f.agent.agent_id.clone();
            let pid = prompt_id.clone();
            let emitter = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if unlock_before_first {
                    device_for_unlock
                        .handle(DeviceCommand::Lock(LockCommand::Unlock {
                            pin: DevicePin::new("1234"),
                        }))
                        .await
                        .unwrap();
                }
                state_for_emit.owned.voice.replies().publish_for_prompt(
                    &session_id,
                    &agent_id,
                    Some(&pid),
                    None,
                    b"First sentence done. ",
                    false,
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                if !unlock_before_first {
                    device_for_unlock
                        .handle(DeviceCommand::Lock(LockCommand::Unlock {
                            pin: DevicePin::new("1234"),
                        }))
                        .await
                        .unwrap();
                }
                state_for_emit.owned.voice.replies().publish_for_prompt(
                    &session_id,
                    &agent_id,
                    Some(&pid),
                    None,
                    b"Second sentence also read.",
                    false,
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                state_for_emit
                    .owned
                    .voice
                    .replies()
                    .publish_turn_complete_for_prompt(&session_id, &agent_id, Some(&pid));
                let _ = state_for_emit.owned.complete_local_prompt_without_advance(
                    &session_id,
                    &agent_id,
                    None,
                );
            });

            let mut drawn_while_unlocked = Vec::new();
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                f.state
                    .stream_local_reply_pieces(&mut reply, true, sentences_tx, |ans| {
                        if !device.is_locked() {
                            drawn_while_unlocked.push(ans.to_owned());
                        }
                    }),
            )
            .await
            .expect("stream_local_reply_pieces must finish cleanly after unlock");
            let _ = emitter.await;
            let mut spoken = Vec::new();
            while let Some(s) = sentences_rx.recv().await {
                spoken.push(s);
            }
            let combined = spoken.join(" ");
            assert!(
                combined.contains("First sentence done.")
                    && combined.contains("Second sentence also read."),
                "{label}: BOTH pieces must be spoken aloud after unlock, got {spoken:?}"
            );
            assert!(!device.is_locked(), "{label}: phone must be unlocked");
        }

        // Open-ended talk locked afterwards must stay completely silent (`may_speak() == false`).
        let f = TalkStateFixture::new("r3150-cal1-p1-open-then-locked");
        let device = f.state.device_services_arc();
        device
            .handle(DeviceCommand::Lock(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        let mut reply = f.state.follow_reply(&f.agent);
        reply.prompt_id = f
            .state
            .ask_spoken(&f.owner, &f.agent, "private open turn")
            .await
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = f
            .state
            .stream_local_reply_pieces(&mut reply, false, tx, |_| {})
            .await;
        assert!(
            rx.try_recv().is_err(),
            "open-ended talk locked afterwards must remain silent"
        );
    }

    /// cal1 1022357 #3 & 1022743 & orch21 1022389 #3: runs the REAL `talk_on_lock_screen` +
    /// `run_finish_worker` path — begun locked, unlocked while listening (`deliver_locked = false`),
    /// answer shown on open screen (`Answered`), then phone re-locks (`LockCommand::Lock`) ->
    /// `talk_on_lock_screen` MUST clear the card immediately and exit so the answer is NEVER
    /// readable on the locked screen.
    #[tokio::test]
    async fn r3150_cal1_p3_started_locked_unlocked_during_listen_then_relocked_clears_answer() {
        use crate::local::{DeviceCommand, DevicePin, LockCommand, LockTalkAgent, LockTalkState};
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::Arc;
        use std::time::Duration;

        struct TestTranscriberGuard;
        impl Drop for TestTranscriberGuard {
            fn drop(&mut self) {
                *super::TEST_TRANSCRIBER_OVERRIDE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        }

        let _serial = super::TEST_TRANSCRIBER_LOCK.lock().await;
        let mut f = TalkStateFixture::new("r3150-cal1-p3-real-relock");
        let run_dir = f._dir.path().join("run");
        let bin_dir = f._dir.path().join("bin");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        let pw_path = bin_dir.join("pw-record");
        let script = [
            "#!/usr/bin/env python3",
            "import math, struct, sys, time",
            "quiet = b''.join(struct.pack('<h', int(math.sin(i * 0.13) * 40)) for i in range(320))",
            "voiced = b''.join(struct.pack('<h', int(math.sin(i * 0.25) * 5500)) for i in range(320))",
            "out = sys.stdout.buffer",
            "try:",
            "    for _ in range(10):",
            "        out.write(quiet); out.flush(); time.sleep(0.015)",
            "    while True:",
            "        out.write(voiced); out.flush(); time.sleep(0.015)",
            "except BrokenPipeError:",
            "    pass",
            "",
        ]
        .join("\n");
        std::fs::write(&pw_path, script).unwrap();
        std::fs::set_permissions(&pw_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut env = crate::device::DeviceEnvironment::without_buses(f._dir.path());
        env.runtime_dir = Some(run_dir);
        env.tool_path = Some(bin_dir.into_os_string());
        let device = Arc::new(crate::device::DeviceServices::new(env));
        device.set_own_screen_for_test();
        let state = Arc::get_mut(&mut f.state).expect("unique state");
        state.owned.device = Arc::clone(&device);

        // Enable Talk while locked (no PIN needed to verify locked -> unlock during listen -> relock).
        device
            .handle(DeviceCommand::Lock(LockCommand::SetTalkWhileLocked {
                on: true,
            }))
            .await
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::TalkTo {
                agent: Some(LockTalkAgent {
                    kernel_id: None,
                    session_id: f.agent.session_id.clone(),
                    agent_id: f.agent.agent_id.clone(),
                    name: Some(f.agent.name.clone()),
                    follows_default: Some(false),
                }),
            }))
            .await
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        assert!(device.is_locked());

        let _guard = TestTranscriberGuard;
        *super::TEST_TRANSCRIBER_OVERRIDE.lock().unwrap() =
            Some(Arc::new(DelayedWordTranscriber {
                words: "private question",
                delay: Duration::from_millis(20),
            }));

        let (finish_tx, finish_rx) = tokio::sync::mpsc::unbounded_channel();
        let worker_state = Arc::clone(&f.state);
        let worker = tokio::spawn(async move {
            worker_state.run_finish_worker(finish_rx).await;
        });

        let mic = Arc::new(super::MicCoordinator::new());
        let talk_owner = device.claim_talk_display();
        let turn_state = Arc::clone(&f.state);
        let turn_mic = Arc::clone(&mic);
        let turn_tx = finish_tx.clone();
        let turn_owner_id = f.owner.clone();
        let turn = tokio::spawn(async move {
            let pause = turn_state
                .voice_conversations()
                .suspend_read_aloud(&turn_owner_id);
            let listening_guard = turn_mic.begin_press_listening(1_000);
            turn_state
                .talk_on_lock_screen(
                    pause,
                    &turn_mic,
                    listening_guard,
                    &turn_tx,
                    talk_owner,
                    1_000,
                )
                .await;
        });

        // 1. Wait until real `talk_on_lock_screen` reaches `Listening` while locked.
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            if device
                .talk()
                .is_some_and(|t| t.state == LockTalkState::Listening)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::Listening),
            "talk_on_lock_screen must enter Listening while locked"
        );

        // 2. Unlock while listening -> `unlocked_during_listen = true`, `deliver_locked = false`.
        device
            .handle(DeviceCommand::Lock(LockCommand::Unlock {
                pin: DevicePin::new(""),
            }))
            .await
            .unwrap();
        assert!(!device.is_locked());

        // 3. Past Power debounce, stop listening via Power -> prompt delivered & Thinking shown.
        tokio::time::sleep(Duration::from_millis(400)).await;
        device.stop_talk_from_power();

        let think_deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < think_deadline {
            if device
                .talk()
                .is_some_and(|t| t.state == LockTalkState::Thinking)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::Thinking),
            "talk_on_lock_screen must reach Thinking on open screen"
        );

        // 4. Complete the agent's answer so `Answered` is displayed on the open screen.
        let active_pid = f
            .state
            .owned
            .session_store
            .get_session(&f.agent.session_id)
            .unwrap()
            .active_prompt_for_agent(&f.agent.agent_id)
            .expect("active prompt exists")
            .id()
            .to_owned();
        f.state.owned.voice.replies().publish_for_prompt(
            &f.agent.session_id,
            &f.agent.agent_id,
            Some(&active_pid),
            None,
            b"Private open answer.",
            false,
        );
        f.state
            .owned
            .voice
            .replies()
            .publish_turn_complete_for_prompt(
                &f.agent.session_id,
                &f.agent.agent_id,
                Some(&active_pid),
            );
        let _ = f.state.owned.complete_local_prompt_without_advance(
            &f.agent.session_id,
            &f.agent.agent_id,
            None,
        );
        let ans_deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < ans_deadline {
            if device
                .talk()
                .is_some_and(|t| t.state == LockTalkState::Answered)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::Answered),
            "Answered card must be visible on open screen before re-lock"
        );

        // 5. Re-lock phone -> REAL `talk_on_lock_screen` must clear the answer card and exit!
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), turn)
            .await
            .expect("real talk_on_lock_screen must exit on re-lock")
            .unwrap();
        assert!(device.is_locked());
        assert!(
            device.talk().is_none(),
            "answer from unlocked-during-listen talk must NOT remain readable on locked screen"
        );

        drop(finish_tx);
        let _ = worker.await;
    }

    /// cal1 1022357 & orch21 1022389 #5: end-to-end test through the REAL `run_press_to_talk` +
    /// REAL `watch_lock_state` reading `chariox-kiosk-screen.json` + REAL `pw-record` pipe + REAL
    /// `chariox-kiosk-talk-state`:
    /// - Press 1 starts Talk 1; Power release (`talk_stop_ms`) ends Talk 1 into slowed finish.
    /// - Press 2 arrives 100 ms (pass 1) and 350 ms (pass 2) later via `chariox-kiosk-screen.json`:
    ///   Talk 2 takes mic & screen AT ONCE and shows its first live word while Talk 1 is still
    ///   finishing!
    /// - Power release ends Talk 2: Talk 1's words arrive ONCE BEFORE Talk 2's words (`[T1, T2]`),
    ///   `chariox-kiosk-talk-state` reports `active: false`, and `talk_in_progress() == false`.
    #[tokio::test]
    async fn r3150_cal1_real_key_path_run_press_to_talk_100ms_and_350ms_second_press_and_power_end()
    {
        use crate::local::{DeviceCommand, LockCommand, LockTalkAgent, LockTalkState};
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::Duration;

        struct TestTranscriberGuard;
        impl Drop for TestTranscriberGuard {
            fn drop(&mut self) {
                *super::TEST_TRANSCRIBER_OVERRIDE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        }

        struct TaggedSlowFirstTranscriber {
            talk1_finishing: Arc<AtomicBool>,
            talk1_finished: Arc<AtomicBool>,
        }

        impl crate::calls::CallTranscriber for TaggedSlowFirstTranscriber {
            fn early_decode(&self) -> bool {
                true
            }
            fn decodes_slowly(&self) -> bool {
                false
            }
            fn transcribe_16khz_pcm<'a>(
                &'a self,
                sound: &'a [u8],
            ) -> crate::calls::CallFuture<'a, String> {
                let peak = sound
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                let is_talk2 = peak >= 7_000;
                let finishing = Arc::clone(&self.talk1_finishing);
                let finished = Arc::clone(&self.talk1_finished);
                Box::pin(async move {
                    if is_talk2 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok("talk two live words".to_owned())
                    } else if finishing.load(Ordering::SeqCst) {
                        // Slowed finish on Talk 1 (1.2 s) so Talk 2 runs concurrently!
                        tokio::time::sleep(Duration::from_millis(1_200)).await;
                        finished.store(true, Ordering::SeqCst);
                        Ok("talk one slow message".to_owned())
                    } else {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok("talk one preview".to_owned())
                    }
                })
            }
        }

        let _serial = super::TEST_TRANSCRIBER_LOCK.lock().await;
        for gap_ms in [100_u64, 350] {
            let mut f = TalkStateFixture::new(&format!("r3150-real-key-{gap_ms}"));
            let run_dir = f._dir.path().join("run");
            let bin_dir = f._dir.path().join("bin");
            std::fs::create_dir_all(&run_dir).unwrap();
            std::fs::create_dir_all(&bin_dir).unwrap();

            // Write fake `pw-record` executable that streams 200 ms quiet room (-58 dBFS) +
            // continuous speech tagged by invocation number (Talk 1 = peak 5000, Talk 2 = peak 8500).
            let pw_path = bin_dir.join("pw-record");
            let count_path = run_dir.join("pw_count");
            let count_line = format!("p = pathlib.Path({:?})", count_path.display().to_string());
            let script = [
                "#!/usr/bin/env python3",
                "import math, pathlib, struct, sys, time",
                &count_line,
                "n = (int(p.read_text()) if p.exists() else 0) + 1",
                "p.write_text(str(n))",
                "amp = 5000 if n == 1 else 8500",
                "quiet = b''.join(struct.pack('<h', int(math.sin(i * 0.13) * 40)) for i in range(320))",
                "voiced = b''.join(struct.pack('<h', int(math.sin(i * 0.25) * amp)) for i in range(320))",
                "out = sys.stdout.buffer",
                "try:",
                "    for _ in range(10):",
                "        out.write(quiet); out.flush(); time.sleep(0.015)",
                "    while True:",
                "        out.write(voiced); out.flush(); time.sleep(0.015)",
                "except BrokenPipeError:",
                "    pass",
                "",
            ]
            .join("\n");
            std::fs::write(&pw_path, script).unwrap();
            std::fs::set_permissions(&pw_path, std::fs::Permissions::from_mode(0o755)).unwrap();

            let mut env = crate::device::DeviceEnvironment::without_buses(f._dir.path());
            env.runtime_dir = Some(run_dir.clone());
            env.tool_path = Some(bin_dir.into_os_string());
            let device = Arc::new(crate::device::DeviceServices::new(env));
            let state = Arc::get_mut(&mut f.state).expect("unique state");
            state.owned.device = Arc::clone(&device);

            device
                .handle(DeviceCommand::Lock(LockCommand::TalkTo {
                    agent: Some(LockTalkAgent {
                        kernel_id: None,
                        session_id: f.agent.session_id.clone(),
                        agent_id: f.agent.agent_id.clone(),
                        name: Some(f.agent.name.clone()),
                        follows_default: Some(false),
                    }),
                }))
                .await
                .unwrap();

            let talk1_finishing = Arc::new(AtomicBool::new(false));
            let talk1_finished = Arc::new(AtomicBool::new(false));
            let _guard = TestTranscriberGuard;
            *super::TEST_TRANSCRIBER_OVERRIDE.lock().unwrap() =
                Some(Arc::new(TaggedSlowFirstTranscriber {
                    talk1_finishing: Arc::clone(&talk1_finishing),
                    talk1_finished: Arc::clone(&talk1_finished),
                }));

            let kiosk_file = run_dir.join(crate::device_interface::KIOSK_SCREEN_STATE_FILE);
            let talk_state_file = run_dir.join(crate::device_interface::KIOSK_TALK_STATE_FILE);
            let pid = std::process::id();
            let write_kiosk = |pressed_ms: Option<u64>, stop_ms: Option<u64>| {
                let tmp = run_dir.join("kiosk-screen.tmp");
                let body = serde_json::json!({
                    "screen_blanked": false,
                    "pid": pid,
                    "in_use": true,
                    "uses": 1,
                    "talk_pressed_ms": pressed_ms,
                    "talk_stop_ms": stop_ms,
                });
                std::fs::write(&tmp, body.to_string()).unwrap();
                std::fs::rename(&tmp, &kiosk_file).unwrap();
            };
            write_kiosk(None, None);

            let watch_dev = Arc::clone(&device);
            let watch_task = tokio::spawn(async move {
                watch_dev.watch_lock_state().await;
            });
            let ptt_state = Arc::clone(&f.state);
            let ptt_task = tokio::spawn(async move {
                ptt_state.run_press_to_talk().await;
            });

            // Wait for startup `chariox-kiosk-talk-state` active=false.
            tokio::time::sleep(Duration::from_millis(120)).await;

            // 1. Press 1 via REAL `chariox-kiosk-screen.json`.
            let p1 = crate::device_interface::since_boot_ms().unwrap();
            write_kiosk(Some(p1), None);
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            while std::time::Instant::now() < deadline {
                if device
                    .talk()
                    .is_some_and(|t| t.state == LockTalkState::Listening)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(
                device.talk().map(|t| t.state),
                Some(LockTalkState::Listening),
                "gap={gap_ms}ms: Talk 1 must reach Listening via kiosk file"
            );
            // Let Talk 1 run briefly, then arm slowed finish and press Power!
            tokio::time::sleep(Duration::from_millis(250)).await;
            talk1_finishing.store(true, Ordering::SeqCst);
            let s1 = crate::device_interface::since_boot_ms().unwrap().max(p1);
            write_kiosk(Some(p1), Some(s1));

            // 2. Wait exact `gap_ms` (100 ms or 350 ms), then send Press 2 (N2 > E1) via kiosk file!
            tokio::time::sleep(Duration::from_millis(gap_ms)).await;
            let p2 = crate::device_interface::since_boot_ms()
                .unwrap()
                .max(p1 + 1)
                .max(s1 + 1);
            write_kiosk(Some(p2), Some(s1));

            // Verify Talk 2 shows its first live word BEFORE Talk 1's 1.2 s finish completes!
            let t2_deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut saw_t2_word_before_t1_done = false;
            while std::time::Instant::now() < t2_deadline {
                if device.talk().is_some_and(|t| {
                    t.state == LockTalkState::Listening && t.words.contains("talk two")
                }) {
                    if !talk1_finished.load(Ordering::SeqCst) {
                        saw_t2_word_before_t1_done = true;
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                device.talk().is_some_and(|t| t.words.contains("talk two")),
                "gap={gap_ms}ms: Talk 2 must show its first live word immediately, got {:?}",
                device.talk()
            );
            assert!(
                saw_t2_word_before_t1_done,
                "gap={gap_ms}ms: Talk 2 must show live words BEFORE Talk 1's slowed finish ends"
            );

            // 3. Power ends Talk 2 (E2 >= N2).
            tokio::time::sleep(Duration::from_millis(200)).await;
            let s2 = crate::device_interface::since_boot_ms()
                .unwrap()
                .max(s1 + 1)
                .max(p2);
            write_kiosk(Some(p2), Some(s2));

            // 4. Wait for BOTH prompts to arrive in exact FIFO order `[T1, T2]`, each once!
            let done_deadline = std::time::Instant::now() + Duration::from_secs(6);
            while std::time::Instant::now() < done_deadline {
                if f.delivered_prompts().len() >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(
                f.delivered_prompts(),
                vec![
                    "talk one slow message".to_owned(),
                    "talk two live words".to_owned(),
                ],
                "gap={gap_ms}ms: Talk 1 must arrive once BEFORE Talk 2 via real run_press_to_talk"
            );

            // 5. Dismiss Talk 2's Thinking card via Power stop (E3 > E2) and assert BOTH promises
            //    (`cal1` 1022743): `chariox-kiosk-talk-state` reports `active: false` AND
            //    `device.talk_in_progress() == false`.
            let s3 = crate::device_interface::since_boot_ms()
                .unwrap()
                .max(s2 + 1);
            write_kiosk(Some(p2), Some(s3));
            let settle_deadline = std::time::Instant::now() + Duration::from_secs(4);
            let mut active_false_seen = false;
            while std::time::Instant::now() < settle_deadline {
                if let Ok(raw) = std::fs::read_to_string(&talk_state_file) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        if v.get("active") == Some(&serde_json::Value::Bool(false))
                            && !device.talk_in_progress()
                        {
                            active_false_seen = true;
                            break;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                active_false_seen,
                "gap={gap_ms}ms: chariox-kiosk-talk-state must report active=false (file={:?})",
                std::fs::read_to_string(&talk_state_file)
            );
            assert!(
                !device.talk_in_progress(),
                "gap={gap_ms}ms: device.talk_in_progress() must be false after Talk 2 ends"
            );

            ptt_task.abort();
            watch_task.abort();
        }
    }

    /// PART 2 real key-path proof (`cal1` 1023255 & `orch21` 1022961 #5):
    /// 1. Start and end in ONE reading (`N <= E`) NEVER opens `pw-record` (`pw_count == 0`).
    /// 2. Kernel restart seeing pre-existing `E` in `chariox-kiosk-screen.json` accepts the very
    ///    first new press (`N1 > E`) immediately without a spurious stop (F2).
    /// 3. New press (`N2 > N1`) while Talk 1 is STILL LISTENING with live shown words closes Talk 1
    ///    into FINISHING, starts Talk 2 immediately, and delivers BOTH `[T1, T2]` in FIFO order (F5).
    /// 4. Unlocked Talk locked mid-listening enters `WaitsForUnlock` and IGNORES `E` (`talk_stop_ms`)
    ///    so dark-screen / Power stops do not drop preserved words, which still send on unlock (F3).
    #[tokio::test]
    async fn r3150_part2_real_key_path_same_read_f2_restart_f5_new_press_and_f3_waits_for_unlock() {
        use crate::local::{DeviceCommand, DevicePin, LockCommand, LockTalkAgent, LockTalkState};
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::Arc;
        use std::time::Duration;

        struct TestTranscriberGuard;
        impl Drop for TestTranscriberGuard {
            fn drop(&mut self) {
                *super::TEST_TRANSCRIBER_OVERRIDE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        }

        struct PeakTaggedStt;
        impl crate::calls::CallTranscriber for PeakTaggedStt {
            fn early_decode(&self) -> bool {
                true
            }
            fn decodes_slowly(&self) -> bool {
                false
            }
            fn transcribe_16khz_pcm<'a>(
                &'a self,
                sound: &'a [u8],
            ) -> crate::calls::CallFuture<'a, String> {
                let peak = sound
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                    .max()
                    .unwrap_or(0);
                let text = if peak >= 9_000 {
                    "third preserved words"
                } else if peak >= 7_000 {
                    "second live message"
                } else {
                    "first live message"
                };
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Ok(text.to_owned())
                })
            }
        }

        let _serial = super::TEST_TRANSCRIBER_LOCK.lock().await;
        let mut f = TalkStateFixture::new("r3150-part2-real-key");
        let run_dir = f._dir.path().join("run");
        let bin_dir = f._dir.path().join("bin");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let pw_path = bin_dir.join("pw-record");
        let count_path = run_dir.join("pw_count");
        let count_line = format!("p = pathlib.Path({:?})", count_path.display().to_string());
        let script = [
            "#!/usr/bin/env python3",
            "import math, pathlib, struct, sys, time",
            &count_line,
            "n = (int(p.read_text()) if p.exists() else 0) + 1",
            "p.write_text(str(n))",
            "amp = 5000 if n == 1 else (7800 if n == 2 else 9800)",
            "quiet = b''.join(struct.pack('<h', int(math.sin(i * 0.13) * 40)) for i in range(320))",
            "voiced = b''.join(struct.pack('<h', int(math.sin(i * 0.25) * amp)) for i in range(320))",
            "out = sys.stdout.buffer",
            "try:",
            "    for _ in range(8):",
            "        out.write(quiet); out.flush(); time.sleep(0.015)",
            "    while True:",
            "        out.write(voiced); out.flush(); time.sleep(0.015)",
            "except BrokenPipeError:",
            "    pass",
            "",
        ]
        .join("\n");
        std::fs::write(&pw_path, script).unwrap();
        std::fs::set_permissions(&pw_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let kiosk_file = run_dir.join(crate::device_interface::KIOSK_SCREEN_STATE_FILE);
        let pid = std::process::id();
        let write_kiosk = |pressed_ms: Option<u64>, stop_ms: Option<u64>, blanked: bool| {
            let tmp = run_dir.join("kiosk-screen.tmp");
            let body = serde_json::json!({
                "screen_blanked": blanked,
                "pid": pid,
                "in_use": !blanked,
                "uses": 1,
                "talk_pressed_ms": pressed_ms,
                "talk_stop_ms": stop_ms,
            });
            std::fs::write(&tmp, body.to_string()).unwrap();
            std::fs::rename(&tmp, &kiosk_file).unwrap();
        };
        // F2: seed file BEFORE kernel starts with an old press + old stop (simulating kernel restart).
        let old_base = crate::device_interface::since_boot_ms()
            .unwrap()
            .saturating_sub(5_000);
        write_kiosk(Some(old_base), Some(old_base + 500), false);

        let mut env = crate::device::DeviceEnvironment::without_buses(f._dir.path());
        env.runtime_dir = Some(run_dir.clone());
        env.tool_path = Some(bin_dir.into_os_string());
        let device = Arc::new(crate::device::DeviceServices::new(env));
        let state = Arc::get_mut(&mut f.state).expect("unique state");
        state.owned.device = Arc::clone(&device);

        device
            .handle(DeviceCommand::Lock(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        device
            .handle(DeviceCommand::Lock(LockCommand::TalkTo {
                agent: Some(LockTalkAgent {
                    kernel_id: None,
                    session_id: f.agent.session_id.clone(),
                    agent_id: f.agent.agent_id.clone(),
                    name: Some(f.agent.name.clone()),
                    follows_default: Some(false),
                }),
            }))
            .await
            .unwrap();

        let _guard = TestTranscriberGuard;
        *super::TEST_TRANSCRIBER_OVERRIDE.lock().unwrap() = Some(Arc::new(PeakTaggedStt));

        let watch_dev = Arc::clone(&device);
        let watch_task = tokio::spawn(async move {
            watch_dev.watch_lock_state().await;
        });
        let ptt_state = Arc::clone(&f.state);
        let ptt_task = tokio::spawn(async move {
            ptt_state.run_press_to_talk().await;
        });
        tokio::time::sleep(Duration::from_millis(120)).await;

        // 1. Start and its own end in ONE reading (N <= E) -> pw-record MUST NOT open!
        let p0 = crate::device_interface::since_boot_ms().unwrap();
        write_kiosk(Some(p0), Some(p0), false);
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert!(
            !count_path.exists(),
            "start and end in one reading (N <= E) must never open pw-record"
        );

        // 2. First real press after kernel restart (F2): N1 > E opens immediately and shows live words.
        let p1 = crate::device_interface::since_boot_ms()
            .unwrap()
            .max(p0 + 1);
        write_kiosk(Some(p1), Some(p0), false);
        let d1 = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < d1 {
            if device.talk().is_some_and(|t| {
                t.state == LockTalkState::Listening && t.words.contains("first live")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            device
                .talk()
                .is_some_and(|t| t.words.contains("first live")),
            "F2: first press after kernel restart must show live words, got {:?}",
            device.talk()
        );

        // 3. F5: New press (N2 > N1) arrives WHILE Talk 1 is still listening with shown words
        //    (and also simulates End 1 + Start 2 in one reading)! Talk 1 MUST enter FINISHING and
        //    deliver BEFORE Talk 2, and Talk 2 must take mic immediately!
        let e1 = crate::device_interface::since_boot_ms().unwrap().max(p1);
        let p2 = e1 + 1;
        write_kiosk(Some(p2), Some(e1), false);
        let d2 = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < d2 {
            if device.talk().is_some_and(|t| {
                t.state == LockTalkState::Listening && t.words.contains("second live")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            device
                .talk()
                .is_some_and(|t| t.words.contains("second live")),
            "F5: Talk 2 must take mic & screen immediately, got {:?}",
            device.talk()
        );
        let e2 = crate::device_interface::since_boot_ms().unwrap().max(p2);
        write_kiosk(Some(p2), Some(e2), false);

        let d_fifo = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < d_fifo {
            if f.delivered_prompts().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(
            f.delivered_prompts(),
            vec![
                "first live message".to_owned(),
                "second live message".to_owned(),
            ],
            "F5: both Talk 1 (interrupted while showing words) and Talk 2 must arrive in FIFO order"
        );

        // Dismiss Talk 2 card cleanly and verify BOTH `active: false` in talk-state file AND
        // `device.talk_in_progress() == false` (cal1 1028655 test a).
        let talk_state_file = run_dir.join("chariox-kiosk-talk-state");
        let e2_dismiss = e2 + 1;
        write_kiosk(Some(p2), Some(e2_dismiss), false);
        let settle2_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut t2_settled = false;
        while std::time::Instant::now() < settle2_deadline {
            if let Ok(raw) = std::fs::read_to_string(&talk_state_file) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if v.get("active") == Some(&serde_json::Value::Bool(false))
                        && !device.talk_in_progress()
                    {
                        t2_settled = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            t2_settled,
            "chariox-kiosk-talk-state must report active=false and talk_in_progress==false after Talk 2 ends (file={:?})",
            std::fs::read_to_string(&talk_state_file)
        );
        assert!(!device.talk_in_progress());

        // 4. F3: Unlocked Talk 3 shows live words -> phone locks (LockedInBetween -> WaitsForUnlock) ->
        //    kiosk writes E3 >= N3 and screen_blanked=true -> WaitsForUnlock MUST stay alive (ignores E!)
        //    and unlocking afterwards MUST deliver the preserved words!
        let p3 = crate::device_interface::since_boot_ms()
            .unwrap()
            .max(e2_dismiss + 1);
        write_kiosk(Some(p3), Some(e2_dismiss), false);
        let d3 = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < d3 {
            if device.talk().is_some_and(|t| {
                t.state == LockTalkState::Listening && t.words.contains("third preserved")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            device
                .talk()
                .is_some_and(|t| t.words.contains("third preserved")),
            "Talk 3 must show live words before lock"
        );
        device
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap();
        let d_wait = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < d_wait {
            if device
                .talk()
                .is_some_and(|t| t.state == LockTalkState::WaitsForUnlock)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::WaitsForUnlock)
        );

        // Kiosk blanks screen & bumps E3 >= p3 while WaitsForUnlock is active: MUST NOT cancel!
        let e3 = crate::device_interface::since_boot_ms().unwrap().max(p3);
        write_kiosk(Some(p3), Some(e3), true);
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert_eq!(
            device.talk().map(|t| t.state),
            Some(LockTalkState::WaitsForUnlock),
            "F3: WaitsForUnlock must ignore E (talk_stop_ms / dark screen)"
        );

        // Unlock -> preserved words are delivered!
        device
            .handle(DeviceCommand::Lock(LockCommand::Unlock {
                pin: DevicePin::new("1234"),
            }))
            .await
            .unwrap();
        let d_unlock = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < d_unlock {
            if f.delivered_prompts().len() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(
            f.delivered_prompts(),
            vec![
                "first live message".to_owned(),
                "second live message".to_owned(),
                "third preserved words".to_owned(),
            ],
            "F3: unlocking after WaitsForUnlock must deliver preserved words"
        );

        // Dismiss Talk 3's card and assert BOTH `active: false` in talk-state file AND
        // `device.talk_in_progress() == false` (cal1 1028655 test a).
        let e4 = crate::device_interface::since_boot_ms()
            .unwrap()
            .max(e3 + 1);
        write_kiosk(Some(p3), Some(e4), false);
        let settle3_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut t3_settled = false;
        while std::time::Instant::now() < settle3_deadline {
            if let Ok(raw) = std::fs::read_to_string(&talk_state_file) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if v.get("active") == Some(&serde_json::Value::Bool(false))
                        && !device.talk_in_progress()
                    {
                        t3_settled = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            t3_settled,
            "chariox-kiosk-talk-state must report active=false and talk_in_progress==false after Talk 3 ends (file={:?})",
            std::fs::read_to_string(&talk_state_file)
        );
        assert!(!device.talk_in_progress());

        ptt_task.abort();
        watch_task.abort();
    }

    #[tokio::test]
    async fn r3150_mic_coordinator_handoff_matches_press_and_clears_stale_or_unclaimed() {
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        struct DropCounterReader {
            inner: tokio::io::DuplexStream,
            drops: Arc<std::sync::atomic::AtomicUsize>,
        }

        impl tokio::io::AsyncRead for DropCounterReader {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
            }
        }

        impl Drop for DropCounterReader {
            fn drop(&mut self) {
                self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let mic = super::MicCoordinator::new();
        let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        // 1. Matching press claims the live recorder + pre_roll intact and empties the slot.
        let (mut tx1, rx1) = tokio::io::duplex(256);
        tx1.write_all(b"live").await.unwrap();
        drop(tx1);
        mic.store_handoff(super::LiveMicHandoff {
            pressed_ms: 100,
            handed_at: std::time::Instant::now(),
            recorder: Box::new(DropCounterReader {
                inner: rx1,
                drops: Arc::clone(&drops),
            }),
            pre_roll: b"pre-".to_vec(),
        });
        let (mut rec, pre) = mic
            .take_handoff_for_press(100)
            .expect("matching press must claim live handoff");
        assert_eq!(pre, b"pre-");
        let mut live = Vec::new();
        rec.read_to_end(&mut live).await.unwrap();
        assert_eq!(live, b"live");
        drop(rec);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(mic.take_handoff_for_press(100).is_none());

        // 2. Mismatched press drops the stale recorder immediately instead of leaking it.
        let (_tx2, rx2) = tokio::io::duplex(64);
        mic.store_handoff(super::LiveMicHandoff {
            pressed_ms: 200,
            handed_at: std::time::Instant::now(),
            recorder: Box::new(DropCounterReader {
                inner: rx2,
                drops: Arc::clone(&drops),
            }),
            pre_roll: Vec::new(),
        });
        assert!(mic.take_handoff_for_press(201).is_none());
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 2);

        // 3. Expired handoff (> LIVE_MIC_HANDOFF_MAX_AGE) is rejected and dropped.
        let (_tx3, rx3) = tokio::io::duplex(64);
        mic.store_handoff(super::LiveMicHandoff {
            pressed_ms: 300,
            handed_at: std::time::Instant::now()
                .checked_sub(super::LIVE_MIC_HANDOFF_MAX_AGE + Duration::from_secs(1))
                .expect("instant subtraction"),
            recorder: Box::new(DropCounterReader {
                inner: rx3,
                drops: Arc::clone(&drops),
            }),
            pre_roll: Vec::new(),
        });
        assert!(mic.take_handoff_for_press(300).is_none());
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 3);

        // 4. PressListeningGuard sets press_listening=true, clears unclaimed <= pressed_ms on drop,
        //    and preserves any handoff already stored for a newer press N2 > N1.
        let sub = mic.subscribe_press_listening();
        assert!(!*sub.borrow());
        let (_tx4, rx4) = tokio::io::duplex(64);
        {
            let _guard = mic.begin_press_listening(400);
            assert!(*sub.borrow());
            mic.store_handoff(super::LiveMicHandoff {
                pressed_ms: 400,
                handed_at: std::time::Instant::now(),
                recorder: Box::new(DropCounterReader {
                    inner: rx4,
                    drops: Arc::clone(&drops),
                }),
                pre_roll: Vec::new(),
            });
        }
        assert!(!*sub.borrow());
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            4,
            "dropping PressListeningGuard must drop unclaimed handoff <= pressed_ms"
        );

        let (_tx5, rx5) = tokio::io::duplex(64);
        {
            let _guard = mic.begin_press_listening(500);
            mic.store_handoff(super::LiveMicHandoff {
                pressed_ms: 505,
                handed_at: std::time::Instant::now(),
                recorder: Box::new(DropCounterReader {
                    inner: rx5,
                    drops: Arc::clone(&drops),
                }),
                pre_roll: Vec::new(),
            });
        }
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            4,
            "dropping PressListeningGuard(500) must NOT drop handoff for newer press 505"
        );
        assert!(mic.take_handoff_for_press(505).is_some());
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 5);
    }

    #[test]
    fn spoken_briefs_join_call_pre_tool_and_read_aloud_guidance_once() {
        let shared = "Whenever the person asks to call someone (in any wording, including a \
            regular phone call), dial right away with chariox.call.request (or \
            chariox.call.place) without asking first; only open the Phone app when they ask to \
            open it. Reply in the language the person spoke. If you need a tool, first write one \
            short sentence that says what you do now — naming the thing or the person, for \
            example \"I'm ringing the dentist.\" or \"I'm looking at your Friday.\" (\"One \
            moment\" or \"Let me check\" alone says nothing) — then use the tool at once in the \
            same reply; if no tool is needed, start with the answer itself. Your own notes, \
            memory and files come after the answer, never before it. Your answer is read aloud: \
            after an action, one short plain sentence stating what you did and naming who any \
            message went to (or, if it failed, what went wrong or what you need); for a question, \
            give everything asked, as short as possible; do not read back or quote a message body \
            unless asked.";
        assert!(super::SPOKEN_WHILE_LOCKED.ends_with(shared));
        assert!(super::SPOKEN_ANSWER_BRIEF.ends_with(shared));
        assert!(super::SPOKEN_WHILE_LOCKED.contains("locked phone from speech-to-text"));
        assert!(super::SPOKEN_WHILE_LOCKED.contains("phonetic mishearings"));
        assert!(super::SPOKEN_WHILE_LOCKED.contains("Do not bypass Chariox tools"));
        assert!(super::SPOKEN_ANSWER_BRIEF.starts_with("Spoken request from speech-to-text;"));
        assert!(super::SPOKEN_ANSWER_BRIEF.contains("phonetic mishearings"));
        assert_eq!(
            super::SPOKEN_ANSWER_BRIEF
                .matches("language the person spoke")
                .count(),
            1
        );
        assert_eq!(
            super::SPOKEN_WHILE_LOCKED
                .matches("language the person spoke")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn row_3370_unlocked_talk_terminal_wait_exits_after_short_grace_when_page_is_gone() {
        use crate::device::TalkStopSource;
        use crate::local::LockTalkState;

        assert_eq!(
            super::unlocked_talk_terminal_grace(LockTalkState::Answered),
            super::UNLOCKED_ANSWERED_TERMINAL_GRACE
        );
        for notice in [
            LockTalkState::NothingHeard,
            LockTalkState::NoAgent,
            LockTalkState::Failed,
            LockTalkState::NoMicrophone,
            LockTalkState::NoSpeechModel,
        ] {
            assert_eq!(
                super::unlocked_talk_terminal_grace(notice),
                super::UNLOCKED_NOTICE_TERMINAL_GRACE,
                "terminal state {notice:?} must use bounded notice grace"
            );
        }

        // Neither lock nor talk_stops fires (simulating a crashed/closed page or another App in front):
        // terminal wait must exit on its own once the bounded grace elapses.
        let (_tx, mut talk_stops) = tokio::sync::watch::channel((0u64, TalkStopSource::Button));
        let _ = *talk_stops.borrow_and_update();
        let wait = super::wait_for_unlocked_talk_terminal_dismiss(
            std::future::pending::<()>(),
            &mut talk_stops,
            std::time::Duration::from_millis(40),
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .expect("unlocked talk terminal wait must not hang when the page is gone");
    }

    #[test]
    fn r3150_live_mic_handoff_trims_leading_silence_but_preserves_early_speech() {
        let make_frame = |amp: i16| -> Vec<u8> {
            let mut out = Vec::with_capacity(640);
            for i in 0..320usize {
                let s = ((i as f32 * 0.25).sin() * (amp as f32)) as i16;
                out.extend_from_slice(&s.to_le_bytes());
            }
            out
        };
        let quiet = make_frame(10);
        let speech = make_frame(4_000);

        // 1. 200 ms (10 frames) of pure pre-press silence is dropped cleanly.
        let mut pure_silence = Vec::new();
        for _ in 0..10 {
            pure_silence.extend_from_slice(&quiet);
        }
        assert!(
            super::trim_leading_silence_pre_roll(pure_silence).is_empty(),
            "pure pre-press silence must not inflate heard/owner/STT buffers"
        );

        // 2. 6 quiet frames + 4 speech frames keeps 2 lead-in frames + all 4 speech frames (6 frames).
        let mut early_speech = Vec::new();
        for _ in 0..6 {
            early_speech.extend_from_slice(&quiet);
        }
        for _ in 0..4 {
            early_speech.extend_from_slice(&speech);
        }
        let kept = super::trim_leading_silence_pre_roll(early_speech);
        assert_eq!(
            kept.len(),
            6 * 640,
            "must preserve 40 ms lead-in plus all early speech frames"
        );
    }
}
