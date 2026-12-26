// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An Answer the modem refuses (row 1794). A tap about a second after the first ring can come too early for the modem.
//! ModemManager then ends its own entry of the call (reason `error`) although the call still rings, and lists the same
//! call again as a new one. The kernel call stays the same for the person: the answer looks for that new entry for a
//! short time and answers it once. One tap never answers more than one call, and never another caller's.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::error::DaemonError;

use super::book::TrackedCall;
use super::bridge::{BridgeHandle, CallAudioUse};
use super::modem::{ModemCall, ModemCallState};
use super::{refuse, CallService, CallServiceState};

/// How long an answer the modem refused looks for the call that still rings.
const LOOK_FOR: Duration = Duration::from_secs(2);
/// The least time the look after a refused second try gets.
const LOOK_AGAIN_FOR: Duration = Duration::from_millis(500);
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// The second try waits this long after the refusal. Measured on the phone: refused 1.06 s after the first ring, never
/// refused from 1.2 s on (42 calls).
const SECOND_TRY_AFTER: Duration = Duration::from_millis(500);
/// Someone declined the call while its answer was still running.
pub const DECLINED_FIRST: &str = "call_declined_first";
/// The person answered or took over the call while the agent's answer was still running.
pub const PERSON_TOOK_OVER: &str = "call_person_took_over";

/// How a person's action interrupted a running agent answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AnswerInterrupt {
    None,
    Declined,
    TakenOver,
}

pub(super) fn interrupt_error(interrupt: AnswerInterrupt) -> DaemonError {
    match interrupt {
        AnswerInterrupt::Declined => refuse(DECLINED_FIRST, "The call was declined.", false),
        AnswerInterrupt::TakenOver => refuse(PERSON_TOOK_OVER, "The person took the call.", false),
        AnswerInterrupt::None => {
            refuse("call_not_ringing", "This call is no longer ringing.", false)
        }
    }
}

/// What became of an Answer to a call that still rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnswerStep {
    #[default]
    None,
    /// On its way to the modem. `declined`: someone declined meanwhile; `taken_over`: the person
    /// took over an agent's running answer meanwhile.
    Running {
        agent: bool,
        declined: bool,
        taken_over: bool,
        refused: bool,
    },
    /// The modem refused it. ModemManager may still list the ringing call again as a new one.
    Refused,
}

impl AnswerStep {
    /// Whether a decline or take-over interrupted this running answer.
    pub(super) fn interrupt(self) -> AnswerInterrupt {
        match self {
            Self::Running { declined: true, .. } => AnswerInterrupt::Declined,
            Self::Running {
                taken_over: true, ..
            } => AnswerInterrupt::TakenOver,
            _ => AnswerInterrupt::None,
        }
    }

    /// The step once the action is over; `ringing` says that the call was left as it was.
    pub fn settled(self, ringing: bool) -> Self {
        match self {
            Self::Running { refused: true, .. } if ringing => Self::Refused,
            Self::Running { .. } => Self::None,
            other => other,
        }
    }
}

enum Look {
    /// Rings under this modem call id.
    Ringing(String),
    NotYet,
    /// Answered, ended, or not to be told apart from another caller's.
    Over,
}

/// ModemManager's own mark for an entry it ended because the modem refused the answer.
pub fn ended_by_refusal(state: ModemCallState, state_reason: Option<&str>) -> bool {
    state == ModemCallState::Terminated && state_reason == Some("error")
}

/// The one ringing call of the same caller that no open call stands for yet. A caller without a number cannot be told
/// apart from another one, and two such calls cannot be told apart from each other: neither is taken.
pub fn listed_again<'a>(
    modem_calls: &'a [ModemCall],
    open: &BTreeMap<String, TrackedCall>,
    refused: &TrackedCall,
) -> Option<&'a ModemCall> {
    let number = refused.snapshot.number.as_deref()?;
    let mut same_caller = modem_calls.iter().filter(|call| {
        call.modem_id == refused.modem_id
            && call.is_declinable_incoming()
            && call.number.trim() == number
            && !open.values().any(|tracked| {
                tracked.modem_id == call.modem_id && tracked.modem_call_id == call.id
            })
    });
    let call = same_caller.next()?;
    same_caller.next().is_none().then_some(call)
}

impl TrackedCall {
    /// Whether `call` may be this call, listed again while its answer runs: it gets no card of its own until the
    /// answer is over. ModemManager can list a call a moment before its number.
    pub fn may_be_listed_again_as(&self, call: &ModemCall) -> bool {
        let number = call.number.trim();
        matches!(self.answer, AnswerStep::Running { .. })
            && self.modem_id == call.modem_id
            && self
                .snapshot
                .number
                .as_deref()
                .is_some_and(|own| number.is_empty() || number == own)
    }

    /// From now on this call stands for another entry of the modem's list.
    pub fn follow(&mut self, modem_call_id: &str) -> (String, String) {
        // The ring sound waits for the ringing screen by modem call id.
        self.screen_drawn = false;
        let old = std::mem::replace(&mut self.modem_call_id, modem_call_id.to_string());
        (self.modem_id.clone(), old)
    }
}

impl CallServiceState {
    /// The calls held back during an answer that have ended since. Those that still ring are only let go: they are
    /// new calls now. Nothing is let go while an answer runs.
    pub fn take_held_back_and_over(&mut self, modem_calls: &[ModemCall]) -> Vec<ModemCall> {
        if self
            .calls
            .values()
            .any(|tracked| matches!(tracked.answer, AnswerStep::Running { .. }))
        {
            return Vec::new();
        }
        let is = |call: &ModemCall, held: &ModemCall| {
            call.modem_id == held.modem_id && call.id == held.id
        };
        std::mem::take(&mut self.held_back)
            .into_values()
            .filter(|held| {
                !modem_calls
                    .iter()
                    .any(|call| is(call, held) && call.state != ModemCallState::Terminated)
            })
            .collect()
    }

    /// The answer of `call_id` failed. A held-back call of the same number that ended meanwhile was most likely this
    /// call listed again, so it is not reported as a second one. If it still rings, the next look at the modem finds it.
    pub fn let_go_of_the_same_caller(&mut self, call_id: &str) {
        let Some(tracked) = self
            .calls
            .get(call_id)
            .filter(|tracked| matches!(tracked.answer, AnswerStep::Running { .. }))
        else {
            return;
        };
        let number = tracked.snapshot.number.clone();
        self.held_back
            .retain(|_, held| Some(held.number.trim()) != number.as_deref());
    }
}

/// A modem that did not reply at all may still act on the first try: it gets no second one. The same for the program of
/// a device pack that stands before the modem.
pub fn is_refusal(error: &DaemonError) -> bool {
    !matches!(error, DaemonError::RelayTransport { code, .. } if matches!(
        code.as_str(),
        "calls_modem_unavailable"
            | "calls_modem_exec_failed"
            | "calls_modem_timeout"
            | "device_telephony_unreachable"
    ))
}

impl CallService {
    /// Whether a call got no card because an answer ran. Then the modem has to be read again once that answer is over.
    pub fn has_held_back(&self) -> bool {
        !self.lock().held_back.is_empty()
    }

    /// Whether a call was held back during an answer, or a modem signal skipped a call whose own
    /// action was still running. Either means the modem must be read again once the action ends
    /// (row 2094).
    pub fn needs_reconcile(&self) -> bool {
        let state = self.lock();
        !state.held_back.is_empty() || state.reconcile_skipped_acting
    }

    /// Answers a call taken with `begin_answer`. `tracked` follows the call when ModemManager lists it again. For the
    /// kernel's call voice the phone's microphone is off before each try (row 1904).
    pub async fn answer_ringing(
        &self,
        call_id: &str,
        tracked: &mut TrackedCall,
        audio_use: CallAudioUse,
    ) -> Result<(ModemCall, Option<BridgeHandle>), DaemonError> {
        self.not_declined(call_id)?;
        super::validate_modem_id(&tracked.modem_id)?;
        super::validate_call_id(&tracked.modem_call_id)?;
        if self.is_unaccepted(&tracked.modem_id, &tracked.modem_call_id) {
            return Err(super::still_ending());
        }
        // The audio carries the modem's id of the call it was started for.
        let mut audio_of = tracked.modem_call_id.clone();
        let mut bridge = self.audio_before_accept(&audio_of, audio_use).await?;
        let accepted = self
            .accept_ringing(call_id, tracked, audio_use, &mut audio_of, &mut bridge)
            .await;
        match accepted {
            Ok(accepted) => {
                let (modem_id, modem_call_id) =
                    (tracked.modem_id.clone(), tracked.modem_call_id.clone());
                Ok(self
                    .start_answered(&modem_id, &modem_call_id, accepted, bridge, audio_use)
                    .await)
            }
            Err(error) => {
                if let Some(bridge) = bridge {
                    // Declined before a try or after a refused one, or it rings on under a new id: not connected.
                    let not_connected = matches!(
                        &error,
                        DaemonError::RelayTransport { code, .. }
                            if code == DECLINED_FIRST || code == PERSON_TOOK_OVER
                    ) || tracked.modem_call_id != audio_of;
                    if not_connected {
                        self.stop_unaccepted_audio(&audio_of).await;
                    } else {
                        self.give_back_unaccepted(&tracked.modem_id, &audio_of, bridge, &error)
                            .await;
                    }
                }
                Err(error)
            }
        }
    }

    /// The tries of one Answer: the first, and one more when the modem refused it and the call still rings.
    async fn accept_ringing(
        &self,
        call_id: &str,
        tracked: &mut TrackedCall,
        audio_use: CallAudioUse,
        audio_of: &mut String,
        bridge: &mut Option<BridgeHandle>,
    ) -> Result<ModemCall, DaemonError> {
        // Starting the audio takes a moment, in which the call can be declined.
        self.not_declined(call_id)?;
        let first = self
            .backend
            .accept_call(&tracked.modem_id, &tracked.modem_call_id)
            .await;
        let error = match first {
            Err(error) if is_refusal(&error) => error,
            other => return other,
        };
        let refused_at = Instant::now();
        let rings = self
            .find_after_refusal(call_id, tracked, &error, refused_at + LOOK_FOR)
            .await;
        if !rings {
            return Err(error);
        }
        self.not_declined(call_id)?;
        if bridge.is_some() && *audio_of != tracked.modem_call_id {
            // Hang-up and Mute reach the audio by the modem's id of the call. It rings unanswered meanwhile.
            self.stop_unaccepted_audio(audio_of).await;
            *bridge = None;
            audio_of.clone_from(&tracked.modem_call_id);
            *bridge = self.audio_before_accept(audio_of, audio_use).await?;
        }
        tokio::time::sleep(SECOND_TRY_AFTER.saturating_sub(refused_at.elapsed())).await;
        self.not_declined(call_id)?;
        let second = self
            .backend
            .accept_call(&tracked.modem_id, &tracked.modem_call_id)
            .await;
        if let Err(error) = &second {
            // No third try, but the call that rings on keeps its card: ModemManager may need a moment to list it once
            // more.
            if is_refusal(error) {
                let until = (refused_at + LOOK_FOR).max(Instant::now() + LOOK_AGAIN_FOR);
                self.find_after_refusal(call_id, tracked, error, until)
                    .await;
            }
        }
        second
    }

    /// Looks for the call after the modem refused to answer it, and logs what was found.
    async fn find_after_refusal(
        &self,
        call_id: &str,
        tracked: &mut TrackedCall,
        error: &DaemonError,
        until: Instant,
    ) -> bool {
        let refused_at = Instant::now();
        let refused_at_ms = crate::session::unix_epoch_ms();
        self.note_refusal(call_id);
        let old = tracked.modem_call_id.clone();
        let rings = self.look_for_ringing(call_id, tracked, until).await;
        crate::logging::warn_with_fields(
            "calls.answer",
            if rings {
                "the modem refused the answer; the call still rings"
            } else {
                "the modem refused the answer; no ringing call of the same caller was found"
            },
            serde_json::json!({
                "call_id": call_id,
                "modem_call_id": old,
                "rings_as": rings.then_some(&tracked.modem_call_id),
                "after_ring_ms": refused_at_ms.saturating_sub(tracked.snapshot.started_at_ms),
                "looked_ms": refused_at.elapsed().as_millis() as u64,
                "error": error.to_string(),
            }),
        );
        rings
    }

    async fn look_for_ringing(
        &self,
        call_id: &str,
        tracked: &mut TrackedCall,
        until: Instant,
    ) -> bool {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            match tokio::time::timeout(left, self.look_once(call_id, tracked)).await {
                Ok(Look::Ringing(modem_call_id)) => {
                    tracked.modem_call_id = modem_call_id;
                    return true;
                }
                Ok(Look::NotYet) => tokio::time::sleep(LOOK_EVERY.min(left)).await,
                Ok(Look::Over) | Err(_) => return false,
            }
        }
    }

    async fn look_once(&self, call_id: &str, tracked: &TrackedCall) -> Look {
        // No reconcile runs meanwhile: one that read the modem before the call was listed again would end it.
        let _one_at_a_time = self.reconciling.lock().await;
        let Ok(modem_calls) = self.read_modem_calls(&tracked.modem_id).await else {
            return Look::NotYet;
        };
        match modem_calls
            .iter()
            .find(|call| call.id == tracked.modem_call_id)
        {
            Some(call) if call.is_declinable_incoming() => return Look::Ringing(call.id.clone()),
            Some(call)
                if ended_by_refusal(call.state, call.state_reason.as_deref())
                    && tracked.snapshot.number.is_some() => {}
            _ => return Look::Over,
        }
        let mut state = self.lock();
        let Some(call) = listed_again(&modem_calls, &state.calls, tracked) else {
            return Look::NotYet;
        };
        let Some(open) = state.calls.get_mut(call_id) else {
            return Look::Over;
        };
        let old = open.follow(&call.id);
        state.kernel_ended.insert(old);
        state
            .held_back
            .remove(&(call.modem_id.clone(), call.id.clone()));
        Look::Ringing(call.id.clone())
    }

    fn note_refusal(&self, call_id: &str) {
        if let Some(AnswerStep::Running { refused, .. }) = self
            .lock()
            .calls
            .get_mut(call_id)
            .map(|tracked| &mut tracked.answer)
        {
            *refused = true;
        }
    }

    fn not_declined(&self, call_id: &str) -> Result<(), DaemonError> {
        let interrupt = self
            .lock()
            .calls
            .get(call_id)
            .map(|tracked| tracked.answer.interrupt())
            .unwrap_or(AnswerInterrupt::None);
        match interrupt {
            AnswerInterrupt::None => Ok(()),
            other => Err(interrupt_error(other)),
        }
    }

    /// Waits until a decline or person take-over interrupts a running agent answer on `call_id`.
    pub(super) async fn wait_for_answer_interrupt(&self, call_id: &str) -> AnswerInterrupt {
        loop {
            let interrupted = self.answer_interrupted.notified();
            tokio::pin!(interrupted);
            interrupted.as_mut().enable();
            let interrupt = self
                .lock()
                .calls
                .get(call_id)
                .map(|tracked| tracked.answer.interrupt())
                .unwrap_or(AnswerInterrupt::None);
            if interrupt != AnswerInterrupt::None {
                return interrupt;
            }
            interrupted.await;
        }
    }

    /// Tells a running answer that the call was declined and waits until it is over. False when none was running.
    pub async fn decline_over_answer(&self, call_id: &str) -> bool {
        let mut told = false;
        loop {
            let over = self.answer_over.notified();
            tokio::pin!(over);
            over.as_mut().enable();
            match self
                .lock()
                .calls
                .get_mut(call_id)
                .map(|tracked| &mut tracked.answer)
            {
                Some(AnswerStep::Running { declined, .. }) => {
                    *declined = true;
                    self.answer_interrupted.notify_waiters();
                }
                _ => return told,
            }
            told = true;
            over.await;
        }
    }

    /// Tells a running agent answer that the person answered or took over the call, and waits until
    /// it finishes settling. False when no agent answer was running.
    pub(super) async fn take_over_running_answer(&self, call_id: &str) -> bool {
        let mut told = false;
        loop {
            let over = self.answer_over.notified();
            tokio::pin!(over);
            over.as_mut().enable();
            match self
                .lock()
                .calls
                .get_mut(call_id)
                .map(|tracked| &mut tracked.answer)
            {
                Some(AnswerStep::Running {
                    agent: true,
                    taken_over,
                    ..
                }) => {
                    *taken_over = true;
                    self.answer_interrupted.notify_waiters();
                }
                _ => return told,
            }
            told = true;
            over.await;
        }
    }
}
