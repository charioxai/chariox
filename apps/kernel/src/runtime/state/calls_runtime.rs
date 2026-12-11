//! Row 1029: the person's phone calls. The call watcher follows ModemManager; a ringing call is one card on the
//! kernel-wide board (every client of the owner and the Inbox) until it is answered, declined or ends. Every change
//! is stored in the call history and moves the `calls` kernel resource.
use super::*;
use crate::calls::watcher::{follow_modem_manager, installed, ModemSignal};
use crate::calls::PlaceOutcome;
use crate::local::{
    CallActor, CallCommand, CallHandlerChoice, CallResult, CallServiceStatus, CallSnapshot,
    CallState, CALL_HISTORY_MAX_LIMIT,
};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

/// A ringing call's card closes with the call; this only bounds a card whose call end was never seen.
const RING_CARD_SECONDS: u64 = 180;
pub(crate) const CALL_CARD_TYPE: &str = "incoming_call";
pub(crate) const CALL_OPERATION_PREFIX: &str = "call:";
/// What the call shows when "Agent answers" cannot be done on this kernel (row 1029 B5 brings the agent).
pub(crate) const AGENT_UNAVAILABLE_REASON: &str = "the agent can't answer calls on this phone yet";
/// The ringing card's answers in the audit row.
const RINGING_CARD_CLIENT: &str = "ringing card";

fn card_id(call_id: &str) -> String {
    format!("call-ring-{call_id}")
}

fn call_error(code: &str, message: &str) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "calls",
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

fn minute_of_day_now() -> u16 {
    use chrono::Timelike as _;
    let now = chrono::Local::now();
    u16::try_from(now.hour() * 60 + now.minute()).unwrap_or(0)
}

fn call_reply(call: CallSnapshot) -> CallResult {
    CallResult::Call {
        call: Box::new(call),
        lines: Vec::new(),
        next_seq: 0,
    }
}

impl KernelRuntimeState {
    pub(crate) fn calls(&self) -> &Arc<crate::calls::CallService> {
        &self.owned.calls
    }

    pub(crate) async fn call_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        caller: &str,
        command: CallCommand,
    ) -> Result<CallResult, DaemonError> {
        let owner = self.owned.config_projection.local_owner_user_id();
        if !self.owned.kernel_decision_owner_matches(caller, &owner) {
            return Err(call_error(
                "call_not_owner",
                "Only the owner of this kernel uses its phone.",
            ));
        }
        let actor = CallActor::Person {
            client: command_context
                .caller
                .client_id
                .clone()
                .unwrap_or_else(|| command_context.caller.caller_id.clone()),
        };
        let calls = &self.owned.calls;
        let changed = match command {
            CallCommand::Status => {
                return Ok(CallResult::Status {
                    status: CallServiceStatus {
                        modem: calls.modem_state(),
                        open_calls: calls.open_calls(),
                    },
                })
            }
            CallCommand::Place { number, handler } => {
                match calls.place(&number, &handler, actor).await? {
                    PlaceOutcome::Placed(call) => *call,
                    PlaceOutcome::EmergencyNumber(number) => {
                        return Ok(CallResult::EmergencyNumber { number })
                    }
                }
            }
            CallCommand::Answer { call_id, handler } => {
                calls.answer(&call_id, &handler, actor).await?
            }
            CallCommand::Decline { call_id } => calls.decline(&call_id, actor).await?,
            CallCommand::Hangup { call_id } => calls.hangup(&call_id, actor).await?,
            CallCommand::SetAudioRoute {
                call_id,
                muted,
                speaker,
            } => calls.set_audio_route(&call_id, muted, speaker).await?,
            CallCommand::Read { call_id, .. } => {
                let call = match calls.open_call(&call_id) {
                    Some(call) => call,
                    None => self
                        .owned
                        .durable_state_store
                        .call(&call_id)?
                        .ok_or_else(|| call_error("call_not_found", "There is no such call."))?,
                };
                return Ok(call_reply(call));
            }
            CallCommand::History { before_ms, limit } => {
                if !(1..=CALL_HISTORY_MAX_LIMIT).contains(&limit) {
                    return Err(call_error(
                        "call_invalid_limit",
                        "Ask for 1 to 200 calls at a time.",
                    ));
                }
                return Ok(CallResult::History {
                    calls: self
                        .owned
                        .durable_state_store
                        .call_history(before_ms, limit)?,
                });
            }
        };
        self.publish_calls(vec![changed.clone()]).await;
        Ok(call_reply(changed))
    }

    /// Stores each changed call, rings for a new ringing one, closes the card of one that stopped ringing, and
    /// moves the `calls` resource.
    pub(crate) async fn publish_calls(&self, changed: Vec<CallSnapshot>) {
        if changed.is_empty() {
            return;
        }
        for call in &changed {
            if let Err(error) = self.owned.durable_state_store.save_call(call) {
                crate::logging::warn_with_fields(
                    "calls.history",
                    "a call change was not stored",
                    serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
                );
            }
            if call.state == CallState::RingingIn {
                self.ring(call);
            } else {
                let _ = self
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &card_id(&call.call_id))
                    .await;
            }
        }
        self.owned.calls.changes().record_change();
    }

    /// The ringing card: Answer or Decline, from any client of the owner. The first answer wins; the card closes
    /// on every client when the call stops ringing.
    fn ring(&self, call: &CallSnapshot) {
        let Some((modem_id, modem_call_id)) = self.owned.calls.modem_identity(&call.call_id) else {
            return;
        };
        let caller = call
            .number
            .clone()
            .unwrap_or_else(|| "Unknown caller".into());
        // Every client of the owner shows the card: it names the phone that rings, and its operation the kernel.
        let config = self.owned.config_projection.snapshot();
        let phone = config
            .machine_name()
            .unwrap_or_else(|| "this phone".to_string());
        let interaction = RuntimeInteraction::for_kernel_operation(
            card_id(&call.call_id),
            format!(
                "{CALL_OPERATION_PREFIX}{}:{modem_id}:{modem_call_id}",
                config.daemon_id
            ),
            format!("Incoming call on {phone}"),
            format!("{caller} is calling {phone}."),
            vec![
                RuntimeInteractionChoice::new(
                    "answer",
                    "Answer",
                    "answer",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "decline",
                    "Decline",
                    "decline",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
                RuntimeInteractionChoice::new(
                    "agent_answers",
                    "Agent answers",
                    "agent_answers",
                    None,
                ),
            ],
        )
        .with_timeout_sec(RING_CARD_SECONDS);
        let state = self.clone();
        let call_id = call.call_id.clone();
        let owner = self.owned.config_projection.local_owner_user_id();
        tokio::spawn(async move {
            let answer = match state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named(CALL_CARD_TYPE),
                    ACCESS_INTERACTION_SCOPE,
                    &owner,
                    interaction,
                )
                .await
            {
                Ok(answer) => answer,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "calls.card",
                        "the ringing card could not open",
                        serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                    );
                    return;
                }
            };
            // The call may have stopped ringing while the card opened.
            if state
                .owned
                .calls
                .open_call(&call_id)
                .is_none_or(|call| call.state != CallState::RingingIn)
            {
                let _ = state
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, &card_id(&call_id))
                    .await;
                return;
            }
            let Ok(resolution) = answer.await else {
                return;
            };
            let actor = CallActor::Person {
                client: RINGING_CARD_CLIENT.into(),
            };
            let calls = &state.owned.calls;
            let changed = match resolution.explicit_choice() {
                Some("answer") => {
                    calls
                        .answer(&call_id, &CallHandlerChoice::Person, actor)
                        .await
                }
                Some("decline") => calls.decline(&call_id, actor).await,
                Some("agent_answers") => state.agent_answers_from_card(&call_id),
                _ => return,
            };
            match changed {
                Ok(call) => state.publish_calls(vec![call]).await,
                Err(error) => crate::logging::info_with_fields(
                    "calls.card",
                    "the ringing card's answer did not reach the call",
                    serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                ),
            }
        });
    }

    /// "Agent answers" on the ringing card. No agent talks on calls on this kernel yet: the call keeps ringing and
    /// shows why, and publishing the still-ringing call raises its card again with all its choices (a card closes on
    /// any answer).
    fn agent_answers_from_card(&self, call_id: &str) -> Result<CallSnapshot, DaemonError> {
        crate::logging::warn_with_fields(
            "calls.card",
            "the person chose Agent answers; no agent can take calls on this kernel yet",
            serde_json::json!({ "call_id": call_id, "reason": AGENT_UNAVAILABLE_REASON }),
        );
        self.owned
            .calls
            .mark_agent_unavailable(call_id, AGENT_UNAVAILABLE_REASON)
            .ok_or_else(|| call_error("call_not_ringing", "This call is no longer ringing."))
    }

    /// Brings the calls in line with ModemManager after one of its signals.
    pub(crate) async fn reconcile_calls(&self, signal: ModemSignal) {
        if signal == ModemSignal::Modems {
            self.owned.calls.watch_modem().await;
            self.owned.calls.changes().record_change();
        }
        match self.owned.calls.reconcile(minute_of_day_now()).await {
            Ok(changed) => self.publish_calls(changed).await,
            Err(error) => crate::logging::warn_with_fields(
                "calls.watcher",
                "ModemManager's calls could not be read",
                serde_json::json!({ "error": error.to_string() }),
            ),
        }
    }

    /// Follows ModemManager for the kernel's lifetime, on machines that have it.
    pub(crate) async fn run_call_watcher(&self) {
        if !self.owned.calls.follows_modem_manager() {
            return;
        }
        if !(installed("mmcli") && installed("gdbus")) {
            crate::logging::info_with_fields(
                "calls.watcher",
                "no ModemManager tools on this machine; it has no phone calls",
                serde_json::json!({}),
            );
            return;
        }
        follow_modem_manager("gdbus", |signal| self.reconcile_calls(signal)).await;
    }
}
