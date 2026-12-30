// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The kernel's calls: one record per call the modem reports, under a kernel call id. ModemManager is the truth:
//! [`CallService::reconcile`] reads its calls after every change it signals, so a call answered or ended in the
//! phone shell shows here too. The person's actions (answer, decline, hang up, place, audio route) act on the modem
//! and return the changed call.

use std::collections::BTreeSet;

use crate::error::DaemonError;
use crate::local::{
    CallActor, CallAudioOwner, CallAudioRoute, CallAudit, CallDirection, CallEndCause,
    CallEndReason, CallHandler, CallModemState, CallSnapshot, CallState, CallVoiceMode,
};

use super::agent_call::CallEndDetails;
use super::answering::{ended_by_refusal, listed_again, AnswerInterrupt, AnswerStep};
use super::bridge::CallAudioUse;
use super::emergency::normalize_dial_number;
use super::modem::{ModemCall, ModemCallDirection, ModemCallState};
use super::network_answer::NetworkAnswer;
use super::qmi_voice::{numbers_match, QmiCallEndRecord, QmiVoiceCallEndReason, QmiVoiceDirection};
use super::watcher::{ModemCallStateChanged, ModemCallStateReason};
use super::{is_call_already_gone_error, refuse, CallService, Dialled, InboundDecision};

/// What action currently owns a tracked call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallAction {
    #[default]
    None,
    /// An action that cannot be preempted (answer, outgoing setup, remote audio attach/detach).
    Exclusive,
    /// Audio route, keypad tones, take-over, or hand-to-agent: a hang-up preempts it immediately.
    Preemptable,
    /// Hang-up or decline is in flight: no other action may enter or overwrite this call until it finishes.
    Ending,
}

impl CallAction {
    pub fn is_active(self) -> bool {
        self != Self::None
    }
}

/// One open call: its modem identity and what clients see.
#[derive(Debug, Clone)]
pub struct TrackedCall {
    pub modem_id: String,
    pub modem_call_id: String,
    pub snapshot: CallSnapshot,
    /// What action of the person is currently on its way to the modem or audio bridge.
    pub action: CallAction,
    /// True while a Contacts lookup runs for this call and once one was answered, so unknown callers
    /// are not re-queried on every mute/speaker/state update.
    pub contact_lookup_attempted: bool,
    /// Who the other side is, from the Contacts lookup that began when the call came in, with the number it is for.
    pub context: Option<(String, super::CallContext)>,
    /// The agent's first words were made ready for this call, or tried.
    pub hand_over_prepared: bool,
    /// The phone's own page has said that it drew the ringing screen; later reports of this call are repeats.
    pub screen_drawn: bool,
    /// Whether an answer runs or was refused by the modem.
    pub answer: AnswerStep,
    /// The call rings on until the call agent has finished its turn for the call before. Any action on this call ends
    /// the wait: whoever acts first has it.
    pub agent_waits: bool,
    /// Why no voice could speak when the agent tried to answer this ringing call (row 2224).
    pub no_voice_reason: Option<String>,
    /// What the modem said about the network while this call was dialled; empty for a call that came in.
    pub network: NetworkAnswer,
}

/// What a `Place` request led to.
pub enum PlaceOutcome {
    Placed(Box<CallSnapshot>),
    /// An agent asked for an emergency number: nothing was dialled.
    EmergencyNumber(String),
}

fn not_found(call_id: &str) -> DaemonError {
    refuse(
        "call_not_found",
        format!("This call is not open any more ({call_id})."),
        false,
    )
}

fn new_snapshot(call: &ModemCall, direction: CallDirection, now_ms: u64) -> CallSnapshot {
    let number = (!call.number.trim().is_empty()).then(|| call.number.trim().to_string());
    CallSnapshot {
        call_id: format!("call-{:016x}", rand::random::<u64>()),
        direction,
        number,
        contact_name: None,
        state: match direction {
            CallDirection::Incoming => CallState::RingingIn,
            CallDirection::Outgoing => CallState::Dialing,
        },
        handler: CallHandler::None,
        audio: CallAudioRoute::default(),
        audio_owner: None,
        started_at_ms: call.started_at_ms.unwrap_or(now_ms),
        answered_at_ms: None,
        ended_at_ms: None,
        audit: CallAudit {
            handler_chosen_by: None,
            ended_by: None,
            instruction: None,
            voice_mode: CallVoiceMode::None,
            voice_services: Vec::new(),
            disclosure_played: false,
            tools_used: Vec::new(),
            summary: None,
            audio_kept: false,
            guidance: Vec::new(),
            voice_fallback: None,
            voice_timing: None,
            system_prompt_version: None,
        },
        agent_unavailable: None,
        text_locked: None,
        end_cause: None,
    }
}

pub(super) fn end(
    snapshot: &mut CallSnapshot,
    reason: CallEndReason,
    by: Option<CallActor>,
    now_ms: u64,
) {
    end_with_cause(snapshot, reason, None, by, now_ms);
}

pub(super) fn end_with_cause(
    snapshot: &mut CallSnapshot,
    reason: CallEndReason,
    end_cause: Option<CallEndCause>,
    by: Option<CallActor>,
    now_ms: u64,
) {
    snapshot.state = CallState::Ended { reason };
    snapshot.ended_at_ms = Some(now_ms);
    if end_cause.is_some() {
        snapshot.end_cause = end_cause;
    }
    if snapshot.audit.ended_by.is_none() {
        snapshot.audit.ended_by = by;
    }
}

/// A call the kernel dialled, as it stands right after dialling.
fn outgoing_snapshot(call: &ModemCall, number: &str, now_ms: u64) -> CallSnapshot {
    let mut snapshot = new_snapshot(call, CallDirection::Outgoing, now_ms);
    snapshot.number = Some(number.to_string());
    snapshot.state = match call.state {
        ModemCallState::RingingOut => CallState::RingingOut,
        ModemCallState::Active => CallState::Active,
        _ => CallState::Dialing,
    };
    snapshot
}

const MAX_REMEMBERED_MODEM_STATE_CHANGES: usize = 64;
const MAX_REMEMBERED_QMI_END_REASONS: usize = 32;
const QMI_END_REASON_MAX_AGE_MS: u64 = 30_000;

/// On a network that carries only data, a call that never rang failed for that reason, whatever the modem named.
/// A busy, declining or unanswering number was reached, so those words stay.
fn on_data_only_network(
    previous: CallState,
    outcome: (CallEndReason, Option<CallEndCause>),
    network: &NetworkAnswer,
) -> (CallEndReason, Option<CallEndCause>) {
    match outcome.1 {
        Some(
            CallEndCause::Network | CallEndCause::BusyOrRefused | CallEndCause::CreditOrBarred,
        ) if previous == CallState::Dialing && network.only_data() => {
            (CallEndReason::Dropped, Some(CallEndCause::NoVoiceHere))
        }
        _ => outcome,
    }
}

/// How a call the modem ended by itself ended, classifying ModemManager `StateReason` and QMI call
/// end reason into the closed `CallEndCause` enum (Local 1114, row 2542).
fn modem_end_outcome(
    previous: CallState,
    direction: CallDirection,
    state_reason: Option<ModemCallStateReason>,
    qmi_end_reason: Option<QmiVoiceCallEndReason>,
) -> (CallEndReason, Option<CallEndCause>) {
    match previous {
        CallState::RingingIn => (CallEndReason::Missed, None),
        CallState::Active => {
            if matches!(
                state_reason,
                Some(ModemCallStateReason::Error | ModemCallStateReason::AudioSetupFailed)
            ) {
                (CallEndReason::Dropped, None)
            } else {
                (CallEndReason::RemoteEnded, None)
            }
        }
        CallState::Dialing | CallState::RingingOut if direction == CallDirection::Outgoing => {
            if let Some(qmi) = qmi_end_reason {
                if let Some(cause) = qmi.outgoing_pre_answer_cause() {
                    let reason = match cause {
                        CallEndCause::Declined => CallEndReason::Declined,
                        CallEndCause::Busy
                        | CallEndCause::BusyOrRefused
                        | CallEndCause::NoAnswer => CallEndReason::RemoteEnded,
                        CallEndCause::CreditOrBarred
                        | CallEndCause::Network
                        | CallEndCause::NoVoiceHere => CallEndReason::Dropped,
                    };
                    return (reason, Some(cause));
                }
            }
            if matches!(
                state_reason,
                Some(ModemCallStateReason::Error | ModemCallStateReason::AudioSetupFailed)
            ) {
                return (CallEndReason::Dropped, Some(CallEndCause::Network));
            }
            if state_reason == Some(ModemCallStateReason::RefusedOrBusy) {
                // Without a QMI reason we cannot tell busy vs declined and must name neither operator nor credit.
                return (
                    CallEndReason::RemoteEnded,
                    Some(CallEndCause::BusyOrRefused),
                );
            }
            // Ended while still dialing (never reached RingingOut) with no QMI reason: network failure, no credit claim.
            if previous == CallState::Dialing {
                return (CallEndReason::Dropped, Some(CallEndCause::Network));
            }
            (CallEndReason::RemoteEnded, Some(CallEndCause::NoAnswer))
        }
        _ => {
            if matches!(
                state_reason,
                Some(ModemCallStateReason::Error | ModemCallStateReason::AudioSetupFailed)
            ) {
                (CallEndReason::Dropped, None)
            } else {
                (CallEndReason::RemoteEnded, None)
            }
        }
    }
}

fn take_matching_qmi_end_reason(
    records: &mut std::collections::VecDeque<QmiCallEndRecord>,
    direction: CallDirection,
    number: Option<&str>,
    now_ms: u64,
) -> Option<QmiVoiceCallEndReason> {
    records
        .retain(|record| now_ms.saturating_sub(record.observed_at_ms) <= QMI_END_REASON_MAX_AGE_MS);
    let wanted_dir = match direction {
        CallDirection::Outgoing => QmiVoiceDirection::Mo,
        CallDirection::Incoming => QmiVoiceDirection::Mt,
    };
    let index = records.iter().rposition(|record| {
        let dir_ok =
            record.direction == wanted_dir || record.direction == QmiVoiceDirection::Unknown;
        if !dir_ok {
            return false;
        }
        match (number, record.number.as_deref()) {
            (Some(expected), Some(actual)) => numbers_match(expected, actual),
            (None, None) => true,
            // Some modems omit remote_party_number on the final END indication when only one call exists.
            (_, None) => true,
            _ => false,
        }
    })?;
    records.remove(index).map(|record| record.end_reason)
}

fn resolve_modem_state_reason(
    mmcli_reason: Option<&str>,
    watched: Option<&ModemCallStateChanged>,
) -> Option<ModemCallStateReason> {
    let from_mmcli = mmcli_reason
        .and_then(ModemCallStateReason::from_mmcli_str)
        .filter(|reason| *reason != ModemCallStateReason::Unknown);
    from_mmcli.or_else(|| {
        watched
            .map(|change| change.reason)
            .filter(|reason| *reason != ModemCallStateReason::Unknown)
    })
}

fn effective_previous_state(
    previous: CallState,
    watched: Option<&ModemCallStateChanged>,
) -> CallState {
    if previous == CallState::Dialing {
        if let Some(change) = watched {
            if change.old_state == Some(ModemCallState::RingingOut) {
                return CallState::RingingOut;
            }
        }
    }
    previous
}

impl CallService {
    /// Finds the first voice-capable modem and watches it. Called at start and whenever ModemManager changes.
    pub async fn watch_modem(&self) -> CallModemState {
        let listed = self.backend.list_modems().await;
        let failed = listed.is_err();
        let mut modem = match listed {
            Ok(modems) => modems.into_iter().find(|modem| modem.voice_capable),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "calls.modem",
                    "ModemManager did not list its modems",
                    serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
        };
        if let Some(ref mut watched) = modem {
            if let Some(sim_id) = watched.sim_id.as_deref() {
                if let Ok(numbers) = self.backend.list_sim_emergency_numbers(sim_id).await {
                    watched.emergency_numbers = numbers;
                }
            }
        }
        let state = match &modem {
            Some(modem) => CallModemState::Watching {
                modem_id: modem.id.clone(),
                model: modem.model.clone(),
            },
            None => CallModemState::NoModem,
        };
        let mut service = self.lock();
        service.modem = modem;
        // ModemManager numbers its calls from 0 again when it restarts: a remembered id may be a new call now.
        service.modem_ended.clear();
        service.kernel_ended.clear();
        service.held_back.clear();
        service.modem_state_changes.clear();
        service.qmi_end_reasons.clear();
        service.reconcile_skipped_acting = false;
        drop(service);
        self.modem_searches.send_replace(failed);
        if matches!(state, CallModemState::Watching { .. }) {
            self.modem_ready.send_modify(|generation| *generation += 1);
        }
        state
    }

    /// Records a ModemManager `Call.StateChanged` signal before the coalesced `mmcli` read runs so fast call
    /// deletions never drop the termination reason (row 2542).
    pub fn record_modem_state_changed(&self, change: ModemCallStateChanged) {
        let mut state = self.lock();
        if state.modem_state_changes.len() >= MAX_REMEMBERED_MODEM_STATE_CHANGES
            && !state.modem_state_changes.contains_key(&change.call_id)
        {
            if let Some(oldest) = state.modem_state_changes.keys().next().cloned() {
                state.modem_state_changes.remove(&oldest);
            }
        }
        state
            .modem_state_changes
            .insert(change.call_id.clone(), change);
    }

    /// Records a call end reason from `QMI_VOICE_ALL_CALL_STATUS_IND` (`0x002E`) (row 2542).
    pub fn record_qmi_call_end_reason(&self, record: QmiCallEndRecord) {
        let mut state = self.lock();
        if state.qmi_end_reasons.len() >= MAX_REMEMBERED_QMI_END_REASONS {
            state.qmi_end_reasons.pop_front();
        }
        state.qmi_end_reasons.push_back(record);
    }

    /// Moves with each search for the voice modem: true when no list of modems came back.
    pub fn modem_searches(&self) -> tokio::sync::watch::Receiver<bool> {
        self.modem_searches.subscribe()
    }

    /// Moves whenever `watch_modem` finds or recovers a voice-capable modem (row 2542).
    pub fn modem_ready(&self) -> tokio::sync::watch::Receiver<u64> {
        self.modem_ready.subscribe()
    }

    pub fn modem_state(&self) -> CallModemState {
        match &self.lock().modem {
            Some(modem) => CallModemState::Watching {
                modem_id: modem.id.clone(),
                model: modem.model.clone(),
            },
            None => CallModemState::NoModem,
        }
    }

    pub fn open_calls(&self) -> Vec<CallSnapshot> {
        let mut calls: Vec<CallSnapshot> = self
            .lock()
            .calls
            .values()
            .map(|tracked| tracked.snapshot.clone())
            .collect();
        calls.sort_by_key(|call| call.started_at_ms);
        calls
    }

    /// Whether a call rings or is on. A modem that went away has none: its calls are ended only when it is back.
    pub fn call_open(&self) -> bool {
        let state = self.lock();
        state.modem.is_some()
            && state
                .calls
                .values()
                .any(|tracked| !matches!(tracked.snapshot.state, CallState::Ended { .. }))
    }

    pub fn open_call(&self, call_id: &str) -> Option<CallSnapshot> {
        self.lock()
            .calls
            .get(call_id)
            .map(|tracked| tracked.snapshot.clone())
    }

    /// Takes the first report that the ringing screen of this call is drawn: the call and its modem call id. None once
    /// it was told, and for a call that does not ring here.
    pub fn take_screen_drawn(&self, call_id: &str) -> Option<(CallSnapshot, String)> {
        let mut state = self.lock();
        let tracked = state.calls.get_mut(call_id).filter(|tracked| {
            tracked.snapshot.state == CallState::RingingIn && !tracked.screen_drawn
        })?;
        tracked.screen_drawn = true;
        Some((tracked.snapshot.clone(), tracked.modem_call_id.clone()))
    }

    /// The person's "Agent answers" could not be done: the call keeps ringing and shows why.
    pub fn mark_agent_unavailable(&self, call_id: &str, reason: &str) -> Option<CallSnapshot> {
        let mut state = self.lock();
        let tracked = state.calls.get_mut(call_id).filter(|tracked| {
            tracked.snapshot.state == CallState::RingingIn && !tracked.action.is_active()
        })?;
        tracked.snapshot.agent_unavailable = Some(reason.to_string());
        Some(tracked.snapshot.clone())
    }

    /// No voice could speak when the agent tried to answer this ringing call (row 2224): the call
    /// stays ringing and remembers the reason for this ringing card until a voice becomes ready.
    pub fn mark_call_no_voice(&self, call_id: &str, reason: &str) -> Option<CallSnapshot> {
        let mut state = self.lock();
        let tracked = state.calls.get_mut(call_id).filter(|tracked| {
            tracked.snapshot.state == CallState::RingingIn && !tracked.action.is_active()
        })?;
        tracked.snapshot.agent_unavailable = Some(reason.to_string());
        tracked.no_voice_reason = Some(reason.to_string());
        Some(tracked.snapshot.clone())
    }

    /// Remembered per-call no-voice reason while this call still rings and the local voice is not ready.
    pub fn call_no_voice_reason(&self, call_id: &str) -> Option<String> {
        if self.local_voice_ready() {
            return None;
        }
        self.lock().calls.get(call_id).and_then(|tracked| {
            (tracked.snapshot.state == CallState::RingingIn)
                .then(|| tracked.no_voice_reason.clone())
                .flatten()
        })
    }

    /// Clears remembered per-call no-voice refusals on ringing calls after voice or Vault state
    /// changes (row 2224) so a still-ringing call can re-check readiness immediately.
    pub fn clear_call_no_voice_reasons(&self) {
        let changed = {
            let mut state = self.lock();
            let mut changed = false;
            for tracked in state.calls.values_mut() {
                if tracked.no_voice_reason.take().is_some() {
                    tracked.snapshot.agent_unavailable = None;
                    changed = true;
                }
            }
            changed
        };
        if changed {
            self.changes.record_change();
        }
    }

    /// The ringing call now waits for the call agent; none when it does not ring or somebody acts on it already.
    pub fn begin_agent_wait(&self, call_id: &str) -> Option<CallSnapshot> {
        let mut state = self.lock();
        let tracked = state.calls.get_mut(call_id).filter(|tracked| {
            tracked.snapshot.state == CallState::RingingIn && !tracked.action.is_active()
        })?;
        tracked.agent_waits = true;
        Some(tracked.snapshot.clone())
    }

    pub fn agent_waits(&self, call_id: &str) -> bool {
        self.lock().calls.get(call_id).is_some_and(|tracked| {
            tracked.agent_waits && tracked.snapshot.state == CallState::RingingIn
        })
    }

    /// Ends the wait; false when the person or the caller was faster.
    pub fn end_agent_wait(&self, call_id: &str) -> bool {
        self.lock().calls.get_mut(call_id).is_some_and(|tracked| {
            std::mem::take(&mut tracked.agent_waits)
                && tracked.snapshot.state == CallState::RingingIn
        })
    }

    /// The modem identity of an open call, for the card's operation id.
    pub fn modem_identity(&self, call_id: &str) -> Option<(String, String)> {
        self.lock()
            .calls
            .get(call_id)
            .map(|tracked| (tracked.modem_id.clone(), tracked.modem_call_id.clone()))
    }

    /// Without a runtime to bind an agent, an approved call stays ringing.
    pub async fn reconcile(&self, minute_of_day: u16) -> Result<Vec<CallSnapshot>, DaemonError> {
        let (mut changed, approved) = self.reconcile_for_watcher(minute_of_day).await?;
        changed.extend(approved);
        Ok(changed)
    }

    /// The second list contains only newly admitted calls for the assigned
    /// agent. Later modem signals must not retry an answer the owner declined.
    pub async fn reconcile_for_watcher(
        &self,
        minute_of_day: u16,
    ) -> Result<(Vec<CallSnapshot>, Vec<CallSnapshot>), DaemonError> {
        let _one_at_a_time = self.reconciling.lock().await;
        let Some(modem_id) = self.lock().modem.as_ref().map(|modem| modem.id.clone()) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let modem_calls = self.read_modem_calls(&modem_id).await?;
        let now_ms = crate::session::unix_epoch_ms();
        let mut changed = Vec::new();
        let mut new_incoming = Vec::new();
        let mut ended = Vec::new();
        let mut agent_answered = Vec::new();
        let policy = self.policy();
        {
            let mut state = self.lock();
            state.reconcile_skipped_acting = false;
            let never_accepted: BTreeSet<(String, String)> = state
                .active_calls
                .iter()
                .filter(|(_, active)| active.unaccepted)
                .map(|(key, _)| key.clone())
                .collect();
            let tracked_ids: Vec<String> = state.calls.keys().cloned().collect();
            for call_id in tracked_ids {
                let tracked = &state.calls[&call_id];
                if tracked.action.is_active() {
                    state.reconcile_skipped_acting = true;
                    continue;
                }
                let seen = modem_calls.iter().find(|call| {
                    call.modem_id == tracked.modem_id && call.id == tracked.modem_call_id
                });
                // Perhaps connected, with nobody to talk (row 1904): it is being ended (`settle_unaccepted`), never
                // taken for the person's own call.
                if seen.is_some_and(|call| {
                    call.state != ModemCallState::Terminated
                        && never_accepted.contains(&(call.modem_id.clone(), call.id.clone()))
                }) {
                    continue;
                }
                // The call whose answer the modem refused, listed again: still the same call, with the same card.
                let again = (tracked.answer == AnswerStep::Refused
                    && tracked.snapshot.state == CallState::RingingIn
                    && seen.is_some_and(|call| {
                        ended_by_refusal(call.state, call.state_reason.as_deref())
                    }))
                .then(|| listed_again(&modem_calls, &state.calls, tracked))
                .flatten();
                if let Some(again) = again {
                    let tracked = state.calls.get_mut(&call_id).expect("listed key");
                    let old = tracked.follow(&again.id);
                    tracked.answer = AnswerStep::None;
                    state.kernel_ended.insert(old);
                    continue;
                }
                let (tracked_modem_call_id, before) = {
                    let tracked = state.calls.get(&call_id).expect("listed key");
                    (tracked.modem_call_id.clone(), tracked.snapshot.clone())
                };
                let watched = state
                    .modem_state_changes
                    .get(&tracked_modem_call_id)
                    .cloned();
                let mut end_cause: Option<CallEndDetails> = None;
                match seen.map(|call| (call.state, call.state_reason.as_deref())) {
                    None => {
                        let modem_state_reason = resolve_modem_state_reason(None, watched.as_ref());
                        let qmi_end_reason = take_matching_qmi_end_reason(
                            &mut state.qmi_end_reasons,
                            before.direction,
                            before.number.as_deref(),
                            now_ms,
                        );
                        let effective_before =
                            effective_previous_state(before.state, watched.as_ref());
                        let outcome = modem_end_outcome(
                            effective_before,
                            before.direction,
                            modem_state_reason,
                            qmi_end_reason,
                        );
                        let tracked = state.calls.get_mut(&call_id).expect("listed key");
                        let (reason, wire_cause) =
                            on_data_only_network(effective_before, outcome, &tracked.network);
                        end_with_cause(&mut tracked.snapshot, reason, wire_cause, None, now_ms);
                        end_cause = Some(CallEndDetails {
                            reason,
                            end_cause: wire_cause,
                            answered: before.answered_at_ms.is_some(),
                            modem_state_reason,
                            qmi_end_reason,
                        });
                        let modem_call_id = tracked.modem_call_id.clone();
                        state.modem_state_changes.remove(&modem_call_id);
                    }
                    Some((ModemCallState::Terminated, state_reason)) => {
                        let modem_state_reason =
                            resolve_modem_state_reason(state_reason, watched.as_ref());
                        let qmi_end_reason = take_matching_qmi_end_reason(
                            &mut state.qmi_end_reasons,
                            before.direction,
                            before.number.as_deref(),
                            now_ms,
                        );
                        let effective_before =
                            effective_previous_state(before.state, watched.as_ref());
                        let outcome = modem_end_outcome(
                            effective_before,
                            before.direction,
                            modem_state_reason,
                            qmi_end_reason,
                        );
                        let tracked = state.calls.get_mut(&call_id).expect("listed key");
                        let (reason, wire_cause) =
                            on_data_only_network(effective_before, outcome, &tracked.network);
                        end_with_cause(&mut tracked.snapshot, reason, wire_cause, None, now_ms);
                        end_cause = Some(CallEndDetails {
                            reason,
                            end_cause: wire_cause,
                            answered: before.answered_at_ms.is_some(),
                            modem_state_reason,
                            qmi_end_reason,
                        });
                        let modem_call_id = tracked.modem_call_id.clone();
                        state.modem_state_changes.remove(&modem_call_id);
                    }
                    Some((ModemCallState::Active, _)) => {
                        let tracked = state.calls.get_mut(&call_id).expect("listed key");
                        if before.state != CallState::Active {
                            tracked.snapshot.state = CallState::Active;
                            tracked.snapshot.answered_at_ms.get_or_insert(now_ms);
                            if matches!(before.handler, CallHandler::Agent { .. }) {
                                agent_answered.push(call_id.clone());
                            }
                        }
                        if before.handler == CallHandler::None {
                            // Answered outside Chariox: the person is on the call.
                            tracked.snapshot.handler = CallHandler::Person;
                            tracked.snapshot.audit.handler_chosen_by = Some(CallActor::PhoneShell);
                        }
                    }
                    Some((ModemCallState::RingingOut, _)) => {
                        let tracked = state.calls.get_mut(&call_id).expect("listed key");
                        tracked.snapshot.state = CallState::RingingOut;
                    }
                    Some(_) => {}
                }
                let tracked = state.calls.get(&call_id).expect("listed key");
                if tracked.snapshot != before {
                    if tracked.snapshot.state != before.state {
                        crate::logging::info_with_fields(
                            "calls.state",
                            "call state changed",
                            serde_json::json!({
                                "call_id": tracked.snapshot.call_id,
                                "direction": tracked.snapshot.direction,
                                "state": tracked.snapshot.state,
                                "modem_state_reason": end_cause
                                    .as_ref()
                                    .and_then(|c| c.modem_state_reason)
                                    .map(|r| r.as_mmcli_str()),
                                "qmi_end_reason": end_cause
                                    .as_ref()
                                    .and_then(|c| c.qmi_end_reason)
                                    .map(|r| serde_json::json!({ "code": r.code(), "name": r.name() })),
                            }),
                        );
                    }
                    if let Some(cause) = end_cause {
                        ended.push((
                            tracked.snapshot.call_id.clone(),
                            tracked.modem_id.clone(),
                            tracked.modem_call_id.clone(),
                            Some(cause),
                        ));
                    }
                    changed.push(tracked.snapshot.clone());
                }
            }
            for call in state.take_held_back_and_over(&modem_calls) {
                let decision = policy.evaluate_inbound(&call.number, minute_of_day);
                if matches!(decision, InboundDecision::Decline { .. }) {
                    // The policy would not have let it ring.
                    let key = (call.modem_id.clone(), call.id.clone());
                    state.kernel_ended.insert(key);
                    changed.push(self.track_incoming(call, &decision, now_ms));
                    continue;
                }
                // It rang and ended while another call was being answered: nobody saw it.
                let mut snapshot = new_snapshot(&call, CallDirection::Incoming, now_ms);
                end(&mut snapshot, CallEndReason::Missed, None, now_ms);
                changed.push(snapshot.clone());
                state.calls.insert(
                    snapshot.call_id.clone(),
                    TrackedCall {
                        modem_id: call.modem_id,
                        modem_call_id: call.id,
                        snapshot,
                        action: CallAction::None,
                        contact_lookup_attempted: false,
                        context: None,
                        hand_over_prepared: false,
                        screen_drawn: false,
                        answer: AnswerStep::None,
                        agent_waits: false,
                        no_voice_reason: None,
                        network: NetworkAnswer::default(),
                    },
                );
            }
            for call in &modem_calls {
                let known = state.calls.values().any(|tracked| {
                    tracked.modem_id == call.modem_id && tracked.modem_call_id == call.id
                });
                if call.state == ModemCallState::Terminated && !known {
                    continue;
                }
                // Decided anew each time: a call that is let in or declined below is not held back any more, and must
                // not be listed a second time when the answer is over.
                let key = (call.modem_id.clone(), call.id.clone());
                state.held_back.remove(&key);
                if known {
                    continue;
                }
                match call.direction {
                    // Already answered when the kernel first sees it (in the phone shell, or before the kernel
                    // started): the person's call, with no policy and no ringing card.
                    ModemCallDirection::Incoming if call.state == ModemCallState::Active => {
                        let mut snapshot = new_snapshot(call, CallDirection::Incoming, now_ms);
                        snapshot.state = CallState::Active;
                        snapshot.handler = CallHandler::Person;
                        snapshot.answered_at_ms = Some(now_ms);
                        snapshot.audit.handler_chosen_by = Some(CallActor::PhoneShell);
                        changed.push(snapshot.clone());
                        state.calls.insert(
                            snapshot.call_id.clone(),
                            TrackedCall {
                                modem_id: call.modem_id.clone(),
                                modem_call_id: call.id.clone(),
                                snapshot,
                                action: CallAction::None,
                                contact_lookup_attempted: false,
                                context: None,
                                hand_over_prepared: false,
                                screen_drawn: false,
                                answer: AnswerStep::None,
                                agent_waits: false,
                                no_voice_reason: None,
                                network: NetworkAnswer::default(),
                            },
                        );
                    }
                    ModemCallDirection::Incoming
                        if state
                            .calls
                            .values()
                            .any(|tracked| tracked.may_be_listed_again_as(call)) =>
                    {
                        state.held_back.insert(key, call.clone());
                    }
                    ModemCallDirection::Incoming => new_incoming.push(call.clone()),
                    ModemCallDirection::Outgoing => {
                        // Dialled in the phone shell.
                        let mut snapshot = new_snapshot(call, CallDirection::Outgoing, now_ms);
                        snapshot.handler = CallHandler::Person;
                        snapshot.audit.handler_chosen_by = Some(CallActor::PhoneShell);
                        if call.state == ModemCallState::Active {
                            snapshot.state = CallState::Active;
                            snapshot.answered_at_ms = Some(now_ms);
                        }
                        changed.push(snapshot.clone());
                        state.calls.insert(
                            snapshot.call_id.clone(),
                            TrackedCall {
                                modem_id: call.modem_id.clone(),
                                modem_call_id: call.id.clone(),
                                snapshot,
                                action: CallAction::None,
                                contact_lookup_attempted: false,
                                context: None,
                                hand_over_prepared: false,
                                screen_drawn: false,
                                answer: AnswerStep::None,
                                agent_waits: false,
                                no_voice_reason: None,
                                network: NetworkAnswer::default(),
                            },
                        );
                    }
                }
            }
            state.calls.retain(|_, tracked| {
                let open = !matches!(tracked.snapshot.state, CallState::Ended { .. });
                if !open
                    && !ended
                        .iter()
                        .any(|(id, _, _, _)| id == &tracked.snapshot.call_id)
                {
                    ended.push((
                        tracked.snapshot.call_id.clone(),
                        tracked.modem_id.clone(),
                        tracked.modem_call_id.clone(),
                        None,
                    ));
                }
                open
            });
            for (_, modem_id, modem_call_id, _) in &ended {
                state
                    .kernel_ended
                    .insert((modem_id.clone(), modem_call_id.clone()));
            }
        }
        for (call_id, modem_id, modem_call_id, cause) in ended {
            self.stop_remote_audio(&call_id, "call_ended");
            match cause {
                Some(cause) => self.stop_agent_voice_with_cause(&call_id, cause),
                None => self.stop_agent_voice(&call_id),
            }
            self.release_bridge(modem_id, modem_call_id).await;
        }
        for call_id in agent_answered {
            self.start_answered_agent_voice(&call_id).await;
            if let Some(open) = self.open_call(&call_id) {
                if let Some(entry) = changed.iter_mut().find(|call| call.call_id == call_id) {
                    *entry = open;
                }
            }
        }
        let mut approved = Vec::new();
        for call in new_incoming {
            let decision = self.inbound_decision(&call, minute_of_day).await?;
            let snapshot = self.track_incoming(call, &decision, now_ms);
            if decision == InboundDecision::AutoAnswer {
                approved.push(snapshot);
            } else {
                changed.push(snapshot);
            }
        }
        Ok((changed, approved))
    }

    /// The modem's calls, each read on its own, except those ModemManager already reported ended. ModemManager keeps
    /// every ended call until it is deleted: reading them all again made each incoming call ring later than the last.
    pub async fn read_modem_calls(&self, modem_id: &str) -> Result<Vec<ModemCall>, DaemonError> {
        let listed = self.backend.list_call_ids(modem_id).await?;
        let skip: BTreeSet<String> = {
            let mut state = self.lock();
            let state = &mut *state;
            let still_listed =
                |(modem, id): &(String, String)| modem != modem_id || listed.contains(id);
            state.modem_ended.retain(still_listed);
            state.kernel_ended.retain(still_listed);
            let calls = &state.calls;
            // An open call is always read, even under a remembered id.
            state
                .modem_ended
                .iter()
                .filter(|(modem, id)| {
                    modem == modem_id
                        && !calls.values().any(|tracked| {
                            tracked.modem_id == *modem && tracked.modem_call_id == *id
                        })
                })
                .map(|(_, id)| id.clone())
                .collect()
        };
        let mut calls = Vec::with_capacity(listed.len());
        for call_id in listed.iter().filter(|id| !skip.contains(*id)) {
            match self.backend.read_call(modem_id, call_id).await {
                Ok(call) => calls.push(call),
                // A call deleted between the list and its read is gone: the others are still read.
                Err(error) if is_call_already_gone_error(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let mut state = self.lock();
        for call in &calls {
            if call.state == ModemCallState::Terminated {
                state
                    .modem_ended
                    .insert((call.modem_id.clone(), call.id.clone()));
            }
        }
        Ok(calls)
    }

    /// Deletes from ModemManager the calls this kernel tracked and recorded as ended, once ModemManager reports them
    /// ended too, so its call list stays short (GNOME Calls does the same). Run after the ended calls were stored.
    /// A call still open on the modem, or one the kernel never tracked, is never deleted.
    pub async fn delete_ended_modem_calls(&self) {
        let due: Vec<(String, String)> = {
            let mut state = self.lock();
            let state = &mut *state;
            let calls = &state.calls;
            let due: Vec<(String, String)> = state
                .kernel_ended
                .intersection(&state.modem_ended)
                .filter(|(modem, id)| {
                    !calls
                        .values()
                        .any(|tracked| tracked.modem_id == *modem && tracked.modem_call_id == *id)
                })
                .cloned()
                .collect();
            for key in &due {
                state.kernel_ended.remove(key);
            }
            due
        };
        for (modem_id, modem_call_id) in due {
            match self.backend.delete_call(&modem_id, &modem_call_id).await {
                Ok(()) => {}
                Err(error) if is_call_already_gone_error(&error) => {}
                // Still ended and remembered as such: it is not read again, and not deleted again.
                Err(error) => crate::logging::warn_with_fields(
                    "calls.modem",
                    "ModemManager did not delete an ended call",
                    serde_json::json!({ "modem_call_id": modem_call_id, "error": error.to_string() }),
                ),
            }
        }
    }

    fn track_incoming(
        &self,
        call: ModemCall,
        decision: &InboundDecision,
        now_ms: u64,
    ) -> CallSnapshot {
        let mut snapshot = new_snapshot(&call, CallDirection::Incoming, now_ms);
        if let InboundDecision::Decline { reason } = decision {
            crate::logging::info_with_fields(
                "calls.policy",
                "call policy declined an incoming call",
                serde_json::json!({ "call_id": snapshot.call_id, "reason": reason }),
            );
            end(
                &mut snapshot,
                CallEndReason::DeclinedByPolicy,
                Some(CallActor::Policy),
                now_ms,
            );
            return snapshot;
        }
        self.lock().calls.insert(
            snapshot.call_id.clone(),
            TrackedCall {
                modem_id: call.modem_id,
                modem_call_id: call.id,
                snapshot: snapshot.clone(),
                action: CallAction::None,
                contact_lookup_attempted: false,
                context: None,
                hand_over_prepared: false,
                screen_drawn: false,
                answer: AnswerStep::None,
                agent_waits: false,
                no_voice_reason: None,
                network: NetworkAnswer::default(),
            },
        );
        snapshot
    }

    /// Stops the call audio of a call that ended by itself (a no-op when it had none).
    pub(super) async fn release_bridge(&self, modem_id: String, modem_call_id: String) {
        let had_audio = self
            .lock()
            .active_calls
            .remove(&(modem_id, modem_call_id.clone()))
            .is_some();
        if had_audio {
            if let Err(error) = self.stop_bridge_after_end(&modem_call_id).await {
                crate::logging::warn_with_fields(
                    "calls.audio",
                    "the call audio of an ended call did not stop cleanly",
                    serde_json::json!({ "modem_call_id": modem_call_id, "error": error.to_string() }),
                );
            }
        }
    }

    /// Closes a call the kernel ended by itself, for the next publish to store and show, and gives its audio back.
    /// False while an action on the call still runs.
    pub async fn close_ended(&self, modem_id: &str, modem_call_id: &str) -> bool {
        let closed = {
            let mut state = self.lock();
            let open = state
                .calls
                .iter()
                .find(|(_, tracked)| {
                    tracked.modem_id == modem_id && tracked.modem_call_id == modem_call_id
                })
                .map(|(call_id, tracked)| (call_id.clone(), tracked.action.is_active()));
            match open {
                Some((_, true)) => return false,
                Some((call_id, false)) => state.calls.remove(&call_id),
                None => None,
            }
        };
        if let Some(TrackedCall {
            mut snapshot,
            network,
            ..
        }) = closed
        {
            let now_ms = crate::session::unix_epoch_ms();
            let (reason, wire_cause, cause) = {
                let mut state = self.lock();
                state
                    .kernel_ended
                    .insert((modem_id.to_string(), modem_call_id.to_string()));
                let watched = state.modem_state_changes.remove(modem_call_id);
                let modem_state_reason = resolve_modem_state_reason(None, watched.as_ref());
                let qmi_end_reason = take_matching_qmi_end_reason(
                    &mut state.qmi_end_reasons,
                    snapshot.direction,
                    snapshot.number.as_deref(),
                    now_ms,
                );
                let effective_before = effective_previous_state(snapshot.state, watched.as_ref());
                let outcome = modem_end_outcome(
                    effective_before,
                    snapshot.direction,
                    modem_state_reason,
                    qmi_end_reason,
                );
                let (reason, wire_cause) =
                    on_data_only_network(effective_before, outcome, &network);
                let cause = CallEndDetails {
                    reason,
                    end_cause: wire_cause,
                    answered: snapshot.answered_at_ms.is_some(),
                    modem_state_reason,
                    qmi_end_reason,
                };
                (reason, wire_cause, cause)
            };
            end_with_cause(&mut snapshot, reason, wire_cause, None, now_ms);
            self.stop_agent_voice_with_cause(&snapshot.call_id, cause);
            self.unpublished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(snapshot);
            self.changes.record_change();
        }
        self.release_bridge(modem_id.to_string(), modem_call_id.to_string())
            .await;
        true
    }

    /// Takes an open call for one action of the person; `ready` checks its state first.
    pub fn begin_action(
        &self,
        call_id: &str,
        ready: impl FnOnce(&CallSnapshot) -> Result<(), DaemonError>,
    ) -> Result<TrackedCall, DaemonError> {
        self.take_action(call_id, CallAction::Exclusive, AnswerStep::None, ready)
    }

    /// Takes an open call for a route change, take-over, or hand-to-agent that hang-up can preempt immediately.
    pub fn begin_preemptable_action(
        &self,
        call_id: &str,
        ready: impl FnOnce(&CallSnapshot) -> Result<(), DaemonError>,
    ) -> Result<TrackedCall, DaemonError> {
        self.take_action(call_id, CallAction::Preemptable, AnswerStep::None, ready)
    }

    /// True once the call has already ended or a hang-up has preempted the running action.
    pub fn call_is_ending_or_ended(&self, call_id: &str) -> bool {
        self.lock().calls.get(call_id).is_none_or(|tracked| {
            tracked.action == CallAction::Ending
                || matches!(tracked.snapshot.state, CallState::Ended { .. })
        })
    }

    /// Takes a ringing call for a person's answer. A decline meanwhile stops it (`decline_over_answer`).
    pub fn begin_answer(&self, call_id: &str) -> Result<TrackedCall, DaemonError> {
        self.begin_answer_for(call_id, false)
    }

    /// Takes a ringing call for an agent's answer. Both decline and a person taking over interrupt it.
    pub(super) fn begin_agent_answer(&self, call_id: &str) -> Result<TrackedCall, DaemonError> {
        self.begin_answer_for(call_id, true)
    }

    fn begin_answer_for(&self, call_id: &str, agent: bool) -> Result<TrackedCall, DaemonError> {
        let running = AnswerStep::Running {
            agent,
            declined: false,
            taken_over: false,
            refused: false,
        };
        self.take_action(call_id, CallAction::Exclusive, running, |call| {
            match call.state {
                CallState::RingingIn => Ok(()),
                _ => Err(refuse(
                    "call_not_ringing",
                    "This call is no longer ringing.",
                    false,
                )),
            }
        })
    }

    /// Takes the call for a hang-up, preempting audio route changes, take-over, or hand-to-agent.
    pub(super) fn begin_hangup(
        &self,
        call_id: &str,
        ready: impl FnOnce(&CallSnapshot) -> Result<(), DaemonError>,
    ) -> Result<TrackedCall, DaemonError> {
        self.take_action(call_id, CallAction::Ending, AnswerStep::None, ready)
    }

    fn take_action(
        &self,
        call_id: &str,
        next: CallAction,
        answer: AnswerStep,
        ready: impl FnOnce(&CallSnapshot) -> Result<(), DaemonError>,
    ) -> Result<TrackedCall, DaemonError> {
        let mut state = self.lock();
        let tracked = state
            .calls
            .get_mut(call_id)
            .ok_or_else(|| not_found(call_id))?;
        let allowed = match next {
            CallAction::Ending => {
                matches!(tracked.action, CallAction::None | CallAction::Preemptable)
            }
            _ => tracked.action == CallAction::None,
        };
        if !allowed {
            return Err(refuse(
                "call_busy",
                "Another action on this call is still running.",
                true,
            ));
        }
        ready(&tracked.snapshot)?;
        tracked.action = next;
        tracked.answer = answer;
        tracked.agent_waits = false;
        Ok(tracked.clone())
    }

    /// Ends a non-ending action: stores the call's new snapshot, or returns `None` if hang-up preempted it.
    pub fn finish_action(
        &self,
        call_id: &str,
        snapshot: Option<CallSnapshot>,
    ) -> Option<CallSnapshot> {
        self.finish_answer_action(call_id, snapshot).0
    }

    /// Ends an answer action and atomically returns any decline or take-over recorded while it ran.
    pub(super) fn finish_answer_action(
        &self,
        call_id: &str,
        snapshot: Option<CallSnapshot>,
    ) -> (Option<CallSnapshot>, AnswerInterrupt) {
        let mut state = self.lock();
        if snapshot.is_none() {
            state.let_go_of_the_same_caller(call_id);
        }
        let Some(tracked) = state.calls.get_mut(call_id) else {
            return (None, AnswerInterrupt::None);
        };
        if tracked.action == CallAction::Ending {
            return (None, AnswerInterrupt::None);
        }
        let interrupt = tracked.answer.interrupt();
        tracked.action = CallAction::None;
        tracked.answer = tracked.answer.settled(snapshot.is_none());
        self.answer_over.notify_waiters();
        if let Some(snapshot) = snapshot {
            tracked.snapshot = snapshot;
        }
        let snapshot = tracked.snapshot.clone();
        if matches!(snapshot.state, CallState::Ended { .. }) {
            if let Some(ended) = state.calls.remove(call_id) {
                state
                    .kernel_ended
                    .insert((ended.modem_id, ended.modem_call_id));
            }
        }
        (Some(snapshot), interrupt)
    }

    /// Ends a hang-up or decline action, clearing `CallAction::Ending` and removing an ended call.
    fn finish_ending(&self, call_id: &str, snapshot: Option<CallSnapshot>) -> Option<CallSnapshot> {
        let mut state = self.lock();
        if snapshot.is_none() {
            state.let_go_of_the_same_caller(call_id);
        }
        let tracked = state.calls.get_mut(call_id)?;
        tracked.action = CallAction::None;
        tracked.answer = tracked.answer.settled(snapshot.is_none());
        self.answer_over.notify_waiters();
        if let Some(snapshot) = snapshot {
            tracked.snapshot = snapshot;
        }
        let snapshot = tracked.snapshot.clone();
        if matches!(snapshot.state, CallState::Ended { .. }) {
            if let Some(ended) = state.calls.remove(call_id) {
                state
                    .kernel_ended
                    .insert((ended.modem_id, ended.modem_call_id));
            }
        }
        Some(snapshot)
    }

    /// Called when an agent answer accepted on the modem but failed to open voice: atomically checks
    /// whether a person decline or take-over is already waiting on `answer_over`.
    /// - If interrupted (`Declined` or `TakenOver`), publishes `active_snapshot`, clears the active
    ///   action, and wakes the waiter so it hangs up or takes over exactly once.
    /// - If not interrupted (`None`), clears `tracked.answer` while keeping `CallAction::Exclusive`
    ///   so the caller owns the single modem hang-up without racing a late decline.
    pub(super) fn claim_failed_answer_hangup(
        &self,
        call_id: &str,
        active_snapshot: CallSnapshot,
    ) -> AnswerInterrupt {
        let mut state = self.lock();
        let Some(tracked) = state.calls.get_mut(call_id) else {
            return AnswerInterrupt::None;
        };
        let interrupt = tracked.answer.interrupt();
        if interrupt != AnswerInterrupt::None {
            tracked.action = CallAction::None;
            tracked.answer = AnswerStep::None;
            tracked.snapshot = active_snapshot;
            self.answer_over.notify_waiters();
        } else {
            tracked.answer = AnswerStep::None;
        }
        interrupt
    }

    /// The person answers a ringing call from a client or the ringing card.
    pub async fn answer(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        if self.take_over_running_answer(call_id).await
            && self.open_call(call_id).is_some_and(|call| {
                call.state == CallState::Active && matches!(call.handler, CallHandler::Agent { .. })
            })
        {
            return self.take_over_active(call_id, actor).await;
        }
        self.answer_ringing_for_person(call_id, actor).await
    }

    pub(super) async fn answer_ringing_for_person(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        let mut tracked = self.begin_answer(call_id)?;
        let answered = self
            .answer_ringing(call_id, &mut tracked, CallAudioUse::Person)
            .await;
        let mut snapshot = tracked.snapshot;
        match answered {
            Ok(_) => {
                snapshot.state = CallState::Active;
                snapshot.handler = CallHandler::Person;
                snapshot.audio_owner = Some(CallAudioOwner::Phone);
                snapshot.answered_at_ms = Some(crate::session::unix_epoch_ms());
                snapshot.audit.handler_chosen_by = Some(actor);
                Ok(self
                    .finish_action(call_id, Some(snapshot))
                    .ok_or_else(|| not_found(call_id))?)
            }
            Err(error) => {
                self.finish_action(call_id, None);
                Err(error)
            }
        }
    }

    /// The person declines a ringing call. A decline while an answer is still running wins.
    pub async fn decline(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        if self.decline_over_answer(call_id).await
            && self
                .open_call(call_id)
                .is_some_and(|call| call.state == CallState::Active)
        {
            // The modem had already taken the answer.
            return self.hangup(call_id, actor).await;
        }
        let tracked = self.begin_hangup(call_id, |call| match call.state {
            CallState::RingingIn => Ok(()),
            _ => Err(refuse(
                "call_not_ringing",
                "This call is no longer ringing; hang it up instead.",
                false,
            )),
        })?;
        self.end_tracked(call_id, tracked, CallEndReason::Declined, actor)
            .await
    }

    /// The person ends a call that is dialling, ringing out or active.
    pub async fn hangup(
        &self,
        call_id: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        // A call the agent did not get may be connected although it counts as ringing.
        let being_ended = {
            let state = self.lock();
            state.calls.get(call_id).is_some_and(|tracked| {
                state
                    .active_calls
                    .get(&(tracked.modem_id.clone(), tracked.modem_call_id.clone()))
                    .is_some_and(|active| active.unaccepted)
            })
        };
        let tracked = self.begin_hangup(call_id, |call| match call.state {
            CallState::Active | CallState::Dialing | CallState::RingingOut => Ok(()),
            CallState::RingingIn if being_ended => Ok(()),
            CallState::RingingIn => Err(refuse(
                "call_not_active",
                "This call is ringing; decline it instead.",
                false,
            )),
            CallState::Ended { .. } => Err(not_found(&call.call_id)),
        })?;
        self.end_tracked(call_id, tracked, CallEndReason::HungUp, actor)
            .await
    }

    /// Rejects a single incoming call on the cellular network and confirms it actually left
    /// ringing state before reporting `Declined`, strictly bounded by `self.decline_timeout`.
    /// Never acts on any other call on the modem.
    pub async fn decline_on_modem(
        &self,
        modem_id: &str,
        modem_call_id: &str,
        call_id: &str,
        number: Option<&str>,
    ) -> Result<(), DaemonError> {
        let deadline = std::time::Instant::now() + self.decline_timeout;
        let remaining = || deadline.saturating_duration_since(std::time::Instant::now());

        // On Qualcomm QMI/QRTR modems, send direct QMI VOICE_MANAGE_CALLS (UDUB / Cause 17 or
        // RELEASE_SPECIFIED_CALL when a held call exists) and verify baseband release first,
        // because ModemManager's Call.Hangup sends bare QMI_VOICE_END_CALL without UDUB and
        // marks the D-Bus call terminated unconditionally.
        if let Some(native_result) = self
            .backend
            .try_network_reject_incoming(
                modem_id,
                modem_call_id,
                number,
                deadline,
                self.decline_retry_delays,
            )
            .await?
        {
            return native_result;
        }

        // Fast bounded pre-check so an already-expired call stays Missed (never mislabeled Declined),
        // capped at 350 ms so a slow ModemManager never postpones the first hangup.
        let precheck_timeout = remaining().min(std::time::Duration::from_millis(350));
        if !precheck_timeout.is_zero() {
            match self
                .backend
                .get_call_detail_with_timeout(modem_id, modem_call_id, precheck_timeout)
                .await
            {
                Ok(None) => {
                    return Err(refuse("call_not_found", "The call already ended.", false));
                }
                Ok(Some(call)) if call.state == ModemCallState::Terminated => {
                    return Err(refuse("call_not_found", "The call already ended.", false));
                }
                Ok(Some(call)) if !call.is_declinable_incoming() => {
                    return Err(refuse(
                        "call_not_ringing",
                        "This call is no longer ringing; hang it up instead.",
                        false,
                    ));
                }
                Err(error) if super::is_call_already_gone_error(&error) => {
                    return Err(refuse("call_not_found", "The call already ended.", false));
                }
                Ok(Some(_)) | Err(_) => {}
            }
        }

        let max_attempts = self.decline_retry_delays.len() + 1;
        let mut last_state: Option<ModemCallState> = None;
        let mut last_error: Option<DaemonError> = None;
        let mut attempts_run: usize = 0;

        for attempt in 0..max_attempts {
            let rem = remaining();
            if rem.is_zero() {
                break;
            }
            attempts_run += 1;
            match self
                .backend
                .hangup_call_with_timeout(modem_id, modem_call_id, rem)
                .await
            {
                Ok(()) => {
                    let rem = remaining();
                    if rem.is_zero() {
                        break;
                    }
                    match self
                        .backend
                        .get_call_detail_with_timeout(modem_id, modem_call_id, rem)
                        .await
                    {
                        Ok(None) => return Ok(()),
                        Ok(Some(call)) if call.state == ModemCallState::Terminated => {
                            return Ok(());
                        }
                        Ok(Some(call)) if !call.is_declinable_incoming() => {
                            return Err(refuse(
                                "call_not_ringing",
                                "This call is no longer ringing; hang it up instead.",
                                false,
                            ));
                        }
                        Ok(Some(call)) => {
                            last_state = Some(call.state);
                        }
                        Err(error) if super::is_call_already_gone_error(&error) => return Ok(()),
                        Err(error) => {
                            last_error = Some(error);
                        }
                    }
                }
                Err(error) if super::is_call_already_gone_error(&error) => {
                    if attempt == 0 {
                        return Err(refuse("call_not_found", "The call already ended.", false));
                    }
                    return Ok(());
                }
                Err(error) => {
                    last_error = Some(error);
                    let rem = remaining();
                    if rem.is_zero() {
                        break;
                    }
                    if let Ok(Some(call)) = self
                        .backend
                        .get_call_detail_with_timeout(modem_id, modem_call_id, rem)
                        .await
                    {
                        if call.state != ModemCallState::Terminated {
                            if !call.is_declinable_incoming() {
                                return Err(refuse(
                                    "call_not_ringing",
                                    "This call is no longer ringing; hang it up instead.",
                                    false,
                                ));
                            }
                            last_state = Some(call.state);
                        }
                    }
                }
            }

            let delay = self
                .decline_retry_delays
                .get(attempt)
                .or_else(|| self.decline_retry_delays.last())
                .copied()
                .unwrap_or(std::time::Duration::ZERO)
                .min(remaining());
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let rem = remaining();
            if rem.is_zero() {
                break;
            }
            match self
                .backend
                .get_call_detail_with_timeout(modem_id, modem_call_id, rem)
                .await
            {
                Ok(None) => return Ok(()),
                Ok(Some(call)) if call.state == ModemCallState::Terminated => return Ok(()),
                Ok(Some(call)) if !call.is_declinable_incoming() => {
                    return Err(refuse(
                        "call_not_ringing",
                        "This call is no longer ringing; hang it up instead.",
                        false,
                    ));
                }
                Ok(Some(call)) => {
                    last_state = Some(call.state);
                }
                Err(error) if super::is_call_already_gone_error(&error) => return Ok(()),
                Err(error) => {
                    last_error = Some(error);
                }
            }
        }

        crate::logging::warn_with_fields(
            "calls.decline",
            "incoming call did not terminate on the modem after decline attempts",
            serde_json::json!({
                "call_id": call_id,
                "modem_id": modem_id,
                "modem_call_id": modem_call_id,
                "attempts": attempts_run,
                "modem_state": last_state.map(|state| format!("{state:?}")),
                "error": last_error.as_ref().map(|error| error.to_string()),
            }),
        );
        if last_state.is_some() {
            Err(refuse(
                "call_decline_not_confirmed",
                "The phone could not end the incoming call on the network. Try declining again.",
                true,
            ))
        } else {
            Err(refuse(
                "call_decline_failed",
                "The phone could not decline the incoming call on the network. Try declining again.",
                true,
            ))
        }
    }

    pub async fn end_tracked(
        &self,
        call_id: &str,
        tracked: TrackedCall,
        reason: CallEndReason,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        // An agent's voice or remote audio stream stops before the call's audio path goes away.
        self.stop_remote_audio(call_id, "call_ended");
        self.stop_agent_voice(call_id);
        let result = if self.is_unaccepted(&tracked.modem_id, &tracked.modem_call_id) {
            self.end_unaccepted(&tracked.modem_id, &tracked.modem_call_id)
                .await
                .then_some(())
                .ok_or_else(super::still_ending)
        } else if reason == CallEndReason::Declined {
            self.decline_on_modem(
                &tracked.modem_id,
                &tracked.modem_call_id,
                call_id,
                tracked.snapshot.number.as_deref(),
            )
            .await
        } else {
            self.hangup_call(&tracked.modem_id, &tracked.modem_call_id)
                .await
        };
        if result
            .as_ref()
            .err()
            .is_none_or(super::is_call_already_gone_error)
        {
            // A declined call can have audio too: that of an agent whose answer the modem never confirmed (row 1904).
            self.release_bridge(tracked.modem_id, tracked.modem_call_id)
                .await;
        }
        let mut snapshot = tracked.snapshot;
        match result {
            Ok(()) => {
                end(
                    &mut snapshot,
                    reason,
                    Some(actor),
                    crate::session::unix_epoch_ms(),
                );
                Ok(self
                    .finish_ending(call_id, Some(snapshot))
                    .ok_or_else(|| not_found(call_id))?)
            }
            Err(error) if super::is_call_already_gone_error(&error) => {
                // The remote side already terminated the call before hang-up reached the modem:
                // finish cleanly as RemoteEnded so hang-up is idempotent.
                end(
                    &mut snapshot,
                    CallEndReason::RemoteEnded,
                    None,
                    crate::session::unix_epoch_ms(),
                );
                Ok(self
                    .finish_ending(call_id, Some(snapshot))
                    .ok_or_else(|| not_found(call_id))?)
            }
            Err(error) => {
                self.finish_ending(call_id, None);
                Err(error)
            }
        }
    }

    /// Use the modem identity of the tracked call. Tones can include a PIN.
    pub async fn send_keypad_tones(
        &self,
        call_id: &str,
        tones: &str,
    ) -> Result<CallSnapshot, DaemonError> {
        let tracked = self.begin_preemptable_action(call_id, |call| match call.state {
            CallState::Active => Ok(()),
            _ => Err(refuse(
                "call_not_active",
                "Use the keypad once the call is connected.",
                false,
            )),
        })?;
        let result = self
            .send_dtmf(&tracked.modem_id, &tracked.modem_call_id, tones)
            .await;
        let current = self.finish_action(call_id, None);
        crate::logging::info_with_fields(
            "calls.dtmf",
            if result.is_ok() {
                "keypad tones sent"
            } else {
                "keypad tones refused"
            },
            serde_json::json!({ "call_id": tracked.snapshot.call_id, "modem_call_id": tracked.modem_call_id }),
        );
        result?;
        current.ok_or_else(|| not_found(call_id))
    }

    /// Microphone mute and loudspeaker route on an active call (person- or agent-handled).
    pub async fn set_audio_route(
        &self,
        call_id: &str,
        muted: bool,
        speaker: bool,
    ) -> Result<CallSnapshot, DaemonError> {
        // A request can wait for audio startup. Record its arrival separately from the result.
        // Never echo arbitrary client input (including a number supplied as a call id).
        let id = self.lock().calls.contains_key(call_id).then_some(call_id);
        let log = |message: &str, reason: Option<&str>| {
            crate::logging::info_with_fields(
                "calls.audio",
                message,
                serde_json::json!({ "call_id": id, "muted": muted, "speaker": speaker, "reason": reason }),
            );
        };
        let refused = |error: &DaemonError| {
            let reason = match error {
                DaemonError::RelayTransport { code, .. } => code.as_str(),
                _ => "call_audio_route_refused",
            };
            log("audio route refused", Some(reason));
        };
        log("audio route requested", None);
        // Right after the answer the call's audio may still be starting: the route waits for it (without holding
        // the call, so a hang-up meanwhile goes through).
        let _audio = self.audio_ops.lock().await;
        let tracked = self
            .begin_preemptable_action(call_id, |call| match (&call.state, &call.handler) {
                (
                    CallState::Active | CallState::Dialing | CallState::RingingOut,
                    CallHandler::Person | CallHandler::Agent { .. } | CallHandler::AutoAnswer,
                ) => Ok(()),
                _ => Err(refuse(
                    "call_not_active",
                    "Mute and speaker change only on an open outgoing or active call.",
                    false,
                )),
            })
            .inspect_err(refused)?;
        // Keep the phone bridge's recorded route in sync even on remote-audio mute-only changes so
        // handing back to the phone never uses a stale mute flag (and speaker toggles always switch
        // the phone's physical loudspeaker/earpiece).
        let previous_muted = tracked.snapshot.audio.muted;
        let remote_audio = self.set_remote_audio_muted(call_id, muted);
        self.set_agent_audio_muted(call_id, muted);
        let bridge = std::sync::Arc::clone(&self.bridge);
        let modem_call_id = tracked.modem_call_id.clone();
        let routed = tokio::task::spawn_blocking(move || {
            bridge.set_audio_route(&modem_call_id, muted, speaker)
        })
        .await
        .map_err(|error| {
            refuse(
                "call_audio_route_refused",
                format!("The audio route task failed: {error}."),
                true,
            )
        })
        .and_then(|routed| routed);
        match routed {
            Ok(()) => {
                let mut snapshot = tracked.snapshot;
                snapshot.audio = CallAudioRoute { muted, speaker };
                let updated = self
                    .finish_action(call_id, Some(snapshot))
                    .ok_or_else(|| not_found(call_id))
                    .inspect_err(refused)?;
                log("audio route applied", None);
                Ok(updated)
            }
            Err(error) => {
                if self.call_is_ending_or_ended(call_id) {
                    let err = not_found(call_id);
                    refused(&err);
                    return Err(err);
                }
                // Every client sees the route the phone is really in after a refusal.
                let actual = self
                    .bridge
                    .audio_route(&tracked.modem_call_id)
                    .map(|mut audio| {
                        if remote_audio {
                            audio.muted = muted;
                        }
                        let mut snapshot = tracked.snapshot.clone();
                        snapshot.audio = audio;
                        snapshot
                    });
                let rollback_muted = actual.as_ref().map_or(previous_muted, |s| s.audio.muted);
                self.set_agent_audio_muted(call_id, rollback_muted);
                self.finish_action(call_id, actual);
                refused(&error);
                match error {
                    DaemonError::RelayTransport { ref code, .. }
                        if code == "calls_audio_not_restored"
                            || code == "calls_audio_stream_failed"
                            || code == "calls_mic_muted" =>
                    {
                        Err(error)
                    }
                    _ => Err(refuse(
                        "call_audio_route_refused",
                        "The phone could not confirm the microphone or speaker change. Try again.",
                        true,
                    )),
                }
            }
        }
    }

    /// Gives the call just reserved what the modem said about the network while it was dialled.
    pub(super) fn keep_network_answer(&self, call_id: &str, network: NetworkAnswer) {
        if let Some(tracked) = self.lock().calls.get_mut(call_id) {
            tracked.network = network;
        }
    }

    /// Reserves or upgrades the single `TrackedCall` for an outgoing modem call right after dialing,
    /// before any audio-setup `.await`, so `reconcile` can never spawn a second `call_id` for the
    /// same `(modem_id, modem_call_id)` (row 1370).
    ///
    /// Returns `(snapshot, adopted_existing)`. When `adopted_existing` is true, `reconcile` already
    /// saw and published this `call_id` while `dial()` awaited, so any later update or abort must
    /// keep updating or ending that same `call_id` instead of dropping or duplicating it.
    pub fn reserve_outgoing_tracked(
        &self,
        modem_id: &str,
        call: &ModemCall,
        number: &str,
        now_ms: u64,
        contact_lookup_attempted: bool,
        configure: impl FnOnce(&mut CallSnapshot),
    ) -> (CallSnapshot, bool) {
        let mut state = self.lock();
        if let Some(existing_id) = state.calls.iter().find_map(|(call_id, tracked)| {
            (tracked.modem_id == modem_id && tracked.modem_call_id == call.id)
                .then(|| call_id.clone())
        }) {
            let tracked = state.calls.get_mut(&existing_id).expect("matched call_id");
            tracked.snapshot.number = Some(number.to_string());
            if tracked.snapshot.state == CallState::Dialing
                && call.state == ModemCallState::RingingOut
            {
                tracked.snapshot.state = CallState::RingingOut;
            } else if call.state == ModemCallState::Active
                && tracked.snapshot.state != CallState::Active
            {
                tracked.snapshot.state = CallState::Active;
                tracked.snapshot.answered_at_ms.get_or_insert(now_ms);
            }
            configure(&mut tracked.snapshot);
            tracked.action = CallAction::Exclusive;
            tracked.contact_lookup_attempted |= contact_lookup_attempted;
            return (tracked.snapshot.clone(), true);
        }
        let mut snapshot = outgoing_snapshot(call, number, now_ms);
        configure(&mut snapshot);
        state.calls.insert(
            snapshot.call_id.clone(),
            TrackedCall {
                modem_id: modem_id.to_string(),
                modem_call_id: call.id.clone(),
                snapshot: snapshot.clone(),
                action: CallAction::Exclusive,
                contact_lookup_attempted,
                context: None,
                hand_over_prepared: false,
                screen_drawn: false,
                answer: AnswerStep::None,
                agent_waits: false,
                no_voice_reason: None,
                network: NetworkAnswer::default(),
            },
        );
        (snapshot, false)
    }

    pub fn finish_outgoing_tracked(&self, call_id: &str) {
        if let Some(tracked) = self.lock().calls.get_mut(call_id) {
            if tracked.action == CallAction::Exclusive {
                tracked.action = CallAction::None;
            }
        }
    }

    /// Cleans up a reserved outgoing `TrackedCall` after audio setup failed and hangup was attempted.
    ///
    /// - When hangup succeeded (`terminated == true`): removes the entry from `state.calls`; if it
    ///   had been adopted from an earlier `reconcile`, marks it ended and queues it in `unpublished`
    ///   so the already-persisted Recents row receives its terminal state and end timestamp.
    /// - When hangup failed (`terminated == false`): clears `acting` so subsequent `reconcile` keeps
    ///   tracking and ends that same `call_id` when the modem terminates it.
    pub fn abort_outgoing_tracked(&self, call_id: &str, adopted_existing: bool, terminated: bool) {
        if !terminated {
            self.finish_outgoing_tracked(call_id);
            return;
        }
        let removed = self.lock().calls.remove(call_id);
        if adopted_existing {
            if let Some(mut tracked) = removed {
                self.lock()
                    .kernel_ended
                    .insert((tracked.modem_id.clone(), tracked.modem_call_id.clone()));
                let now_ms = crate::session::unix_epoch_ms();
                end(&mut tracked.snapshot, CallEndReason::Dropped, None, now_ms);
                self.unpublished
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(tracked.snapshot);
                self.changes.record_change();
            }
        }
    }

    /// Dials a number for the person. An agent never calls an emergency number; other agent calls come with the
    /// agent binding.
    pub async fn place(&self, number: &str, actor: CallActor) -> Result<CallSnapshot, DaemonError> {
        self.place_with_source(number, super::dial_country::DialSource::Direct, actor)
            .await
    }

    /// Dials a number for the person, qualifying saved contacts without a country code when abroad.
    pub async fn place_with_source(
        &self,
        number: &str,
        source: super::dial_country::DialSource,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        let number = normalize_dial_number(number)
            .map_err(|error| refuse("call_invalid_number", format!("{error}."), false))?;
        let modem_id = self
            .lock()
            .modem
            .as_ref()
            .map(|modem| modem.id.clone())
            .ok_or_else(|| refuse("call_no_modem", "This machine has no phone modem.", false))?;
        let Dialled {
            call,
            number: dialled_number,
            network,
        } = self.dial(&modem_id, &number, source).await?;
        let now_ms = crate::session::unix_epoch_ms();
        let (snapshot, _) =
            self.reserve_outgoing_tracked(&modem_id, &call, &dialled_number, now_ms, false, |s| {
                s.handler = CallHandler::Person;
                s.audio_owner = Some(CallAudioOwner::Phone);
                s.audit.handler_chosen_by = Some(actor);
            });
        self.keep_network_answer(&snapshot.call_id, network);
        crate::logging::info_with_fields(
            "calls.state",
            "call state changed",
            serde_json::json!({
                "call_id": snapshot.call_id,
                "direction": snapshot.direction,
                "state": snapshot.state,
            }),
        );
        // The person's call never waits on the phone's call audio: without it the phone still carries the call.
        self.lock().active_calls.insert(
            (modem_id.clone(), call.id.clone()),
            super::ActiveCall {
                modem_id: modem_id.clone(),
                call: call.clone(),
                bridge: None,
                started_at_ms: now_ms,
                unaccepted: false,
            },
        );
        self.start_person_audio(&modem_id, &call.id).await;
        self.finish_outgoing_tracked(&snapshot.call_id);
        Ok(snapshot)
    }
}
