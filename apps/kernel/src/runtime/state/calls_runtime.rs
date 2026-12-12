//! Row 1029: the person's phone calls. The call watcher follows ModemManager; a ringing call is one card on the
//! kernel-wide board (every client of the owner and the Inbox) until it is answered, declined or ends. Every change
//! is stored in the call history and moves the `calls` kernel resource.
use super::*;
use crate::calls::watcher::{follow_modem_manager, installed, ModemSignal};
use crate::calls::{AgentBinding, PlaceOutcome};
use crate::local::{
    CallActor, CallCommand, CallHandlerChoice, CallResult, CallServiceStatus, CallSnapshot,
    CallState, CallTranscriptLine, OpenCall, CALL_HISTORY_MAX_LIMIT,
};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

/// A ringing call's card closes with the call; this only bounds a card whose call end was never seen.
const RING_CARD_SECONDS: u64 = 180;
pub(crate) const CALL_CARD_TYPE: &str = "incoming_call";
pub(crate) const CALL_OPERATION_PREFIX: &str = "call:";
/// What the call shows when "Agent answers" cannot be done.
pub(crate) const NO_PHONE_AGENT: &str = "no agent is set to answer calls on this phone";
const PHONE_AGENT_GONE: &str = "the phone's agent is not in its Room any more";
const PHONE_AGENT_BUSY: &str = "the agent is already on another call";
const PHONE_AGENT_WORKING: &str = "the agent is busy with other work";
const MAX_INSTRUCTION_CHARS: usize = 500;
/// The ringing card's answers in the audit row.
const RINGING_CARD_CLIENT: &str = "ringing card";

/// The agent's hand-over card of a call: `call-hand-over-<call id>`.
pub(crate) const HAND_OVER_CARD_PREFIX: &str = "call-hand-over-";

/// A request from the phone's own client: its local socket, or a connection from the same machine.
pub(crate) fn from_the_phone(command: &crate::runtime::command::KernelCommand) -> bool {
    command.same_computer
        || command.source == crate::runtime::command::KernelCommandSource::LocalCli
}

/// Records whether a ringing or hand-over card answer came from a remote client (`!from_the_phone`)
/// so the call service routes audio over the relay instead of the phone handset (row 1052).
pub(crate) fn note_call_card_answer_origin(
    calls: &crate::calls::CallService,
    command: &crate::runtime::command::KernelCommand,
    interaction_id: &str,
    choice_id: &str,
) {
    if let Some(call_id) = interaction_id.strip_prefix("call-ring-") {
        if choice_id == "answer" {
            calls.mark_pending_remote_card(call_id, !from_the_phone(command));
        }
    } else if let Some(call_id) = interaction_id.strip_prefix(HAND_OVER_CARD_PREFIX) {
        if choice_id == "take_over" {
            calls.mark_pending_remote_card(call_id, !from_the_phone(command));
        }
    }
}

/// A call card's wording from its registered copy (docs/runtime-card-types.json), with its `{placeholders}` filled.
pub(crate) fn card_copy(card_type: &str, key: &str, values: &[(&str, &str)]) -> String {
    let template = crate::session::runtime_card_copy(card_type, key)
        .unwrap_or_else(|| panic!("card {card_type} has no registered copy `{key}`"));
    values
        .iter()
        .fold(template.to_string(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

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

fn call_reply(call: CallSnapshot, lines: Vec<CallTranscriptLine>) -> CallResult {
    let next_seq = lines.last().map_or(0, |line| line.seq);
    CallResult::Call {
        call: Box::new(call),
        lines,
        next_seq,
    }
}

/// The instruction chips under "Agent answers" (a client sends the chip's text as the reply): what the agent is
/// asked, and the line the kernel says after the disclosure (design 1029, section 2). The first is the default.
const AGENT_CHIPS: [(&str, &str, &str); 3] = [
    (
        "chip_screen",
        "Screen the call: find out who is calling and what it is about, then tell the person.",
        "Who is calling, and what is it about?",
    ),
    (
        "chip_message",
        "Take a message for the person.",
        "They can't take the call. Can I take a message?",
    ),
    (
        "chip_busy",
        "Say the person is busy and will call back.",
        "They are busy and will call back.",
    ),
];

/// The prompt that starts the bound agent's turn: that one turn is the call.
fn call_prompt(call: &CallSnapshot, binding: &AgentBinding) -> String {
    let who = call
        .number
        .as_deref()
        .unwrap_or("an unknown caller (number withheld)");
    let how = match call.direction {
        crate::local::CallDirection::Incoming => format!("Phone call from {who}"),
        crate::local::CallDirection::Outgoing => format!("Phone call to {who}"),
    };
    format!(
        "{how} (call {}). The person asks: {}\n\n\
         You are on the call now. The kernel has already told the other side that they are talking to an \
         automated assistant. Talk only through chariox.call.speak (wait returns what the caller says next), show \
         the person notes with chariox.call.note, use chariox.call.hand_over when the caller needs the person, and \
         end with chariox.call.hang_up {{farewell, summary}}: the summary is what the person reads afterwards.\n\n\
         Rules: say you are an assistant when asked and never claim to be the person. Do not agree to a price, \
         contract, payment or cancellation. Do not give card, bank, ID, address, location, schedule or one-time \
         codes, and do not read Vault or file content aloud. Tell an unknown caller nothing about the person. If \
         the caller asks for a code, a payment or remote access, end the call with one line and write 'likely scam' \
         in the summary.",
        call.call_id, binding.instruction
    )
}

impl KernelRuntimeState {
    pub(crate) fn calls(&self) -> &Arc<crate::calls::CallService> {
        &self.owned.calls
    }

    pub(crate) fn caller_is_call_owner(
        &self,
        caller: &crate::runtime::command::KernelCaller,
    ) -> bool {
        let owner = self.owned.config_projection.local_owner_user_id();
        let identity = caller
            .user_id
            .as_deref()
            .unwrap_or(caller.caller_id.as_str());
        self.owned.kernel_decision_owner_matches(identity, &owner)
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
                        policy: calls.policy(),
                        open_calls: calls
                            .open_calls()
                            .into_iter()
                            .map(|call| OpenCall {
                                lines: calls.lines(&call.call_id, 0),
                                call,
                            })
                            .collect(),
                    },
                })
            }
            CallCommand::Place {
                number,
                handler: CallHandlerChoice::Person,
            } => calls.place(&number, actor).await?,
            CallCommand::Place {
                number,
                handler:
                    CallHandlerChoice::Agent {
                        session_id,
                        agent_id,
                        instruction,
                    },
            } => {
                // An agent never calls an emergency number, whoever asks: the person gets the Call offer.
                let dial = crate::calls::emergency::normalize_dial_number(&number)
                    .map_err(|error| call_error("call_invalid_number", &format!("{error}.")))?;
                if crate::calls::emergency::is_emergency_number(&dial, &[]) {
                    return Ok(CallResult::EmergencyNumber { number: dial });
                }
                // The person's own Agent calls request is the instruction.
                let binding = self.call_binding(
                    caller,
                    &session_id,
                    agent_id.as_deref(),
                    &instruction,
                    None,
                )?;
                self.ensure_agent_free(&binding)?;
                match calls
                    .place_for_agent(&number, binding.clone(), actor)
                    .await?
                {
                    PlaceOutcome::Placed(call) => {
                        self.submit_call_prompt(&binding, &call).await?;
                        *call
                    }
                    PlaceOutcome::EmergencyNumber(number) => {
                        return Ok(CallResult::EmergencyNumber { number })
                    }
                }
            }
            CallCommand::Answer {
                call_id,
                handler: CallHandlerChoice::Person,
            } => {
                if from_the_phone(command_context) {
                    calls.answer(&call_id, actor).await?
                } else {
                    calls.answer_for_remote(&call_id, actor).await?
                }
            }
            CallCommand::Answer {
                call_id,
                handler:
                    CallHandlerChoice::Agent {
                        session_id,
                        agent_id,
                        instruction,
                    },
            } => {
                let binding = self.call_binding(
                    caller,
                    &session_id,
                    agent_id.as_deref(),
                    &instruction,
                    None,
                )?;
                self.ensure_agent_free(&binding)?;
                let (call, _) = calls
                    .answer_by_agent(&call_id, binding.clone(), actor)
                    .await?;
                self.submit_call_prompt(&binding, &call).await?;
                call
            }
            CallCommand::TakeOver { call_id } => {
                if from_the_phone(command_context) {
                    calls.take_over(&call_id, actor).await?
                } else {
                    calls.take_over_for_remote(&call_id, actor).await?
                }
            }
            CallCommand::AttachAudio { call_id } => {
                let (attached, call) = calls.attach_remote_audio(&call_id).await?;
                self.publish_calls(vec![call]).await;
                return Ok(CallResult::AudioAttached {
                    call_id: attached.call_id,
                    stream_id: attached.stream_id,
                    sample_rate_hz: attached.sample_rate_hz,
                    channels: attached.channels,
                });
            }
            CallCommand::PushAudio {
                call_id,
                stream_id,
                seq,
                sample_rate_hz,
                pcm_base64,
            } => {
                calls.push_remote_audio(&call_id, &stream_id, sample_rate_hz, &pcm_base64)?;
                return Ok(CallResult::AudioAccepted { seq });
            }
            CallCommand::DetachAudio {
                call_id,
                stream_id,
                hand_to_phone,
            } => {
                calls
                    .detach_remote_audio(&call_id, &stream_id, hand_to_phone)
                    .await?
            }
            CallCommand::Instruct { call_id, text } => {
                calls.instruct(&call_id, &text)?;
                let call = calls
                    .open_call(&call_id)
                    .ok_or_else(|| call_error("call_not_found", "There is no such call."))?;
                let lines = calls.lines(&call_id, 0);
                return Ok(call_reply(call, lines));
            }
            CallCommand::SetPolicy { policy } => {
                calls.update_policy(policy)?;
                return Ok(CallResult::Status {
                    status: CallServiceStatus {
                        modem: calls.modem_state(),
                        policy: calls.policy(),
                        open_calls: Vec::new(),
                    },
                });
            }
            CallCommand::Decline { call_id } => calls.decline(&call_id, actor).await?,
            CallCommand::Hangup { call_id } => calls.hangup(&call_id, actor).await?,
            CallCommand::SetAudioRoute {
                call_id,
                muted,
                speaker,
            } => calls.set_audio_route(&call_id, muted, speaker).await?,
            CallCommand::Read { call_id, after_seq } => {
                let (call, lines) =
                    match calls.open_call(&call_id) {
                        Some(call) => (call, calls.lines(&call_id, after_seq)),
                        None => {
                            let (call, lines) =
                                self.owned.durable_state_store.call(&call_id)?.ok_or_else(
                                    || call_error("call_not_found", "There is no such call."),
                                )?;
                            let lines = lines
                                .into_iter()
                                .filter(|line| line.seq > after_seq)
                                .collect();
                            (call, lines)
                        }
                    };
                return Ok(call_reply(call, lines));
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
        let lines = calls.lines(&changed.call_id, 0);
        Ok(call_reply(changed, lines))
    }

    /// The agent the person names for a call, in a Room of theirs; no agent named = the Room's focused one.
    fn call_binding(
        &self,
        caller: &str,
        session_id: &str,
        agent_id: Option<&str>,
        instruction: &str,
        opening: Option<String>,
    ) -> Result<AgentBinding, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if !self.acts_for_room_owner(&session, caller) {
            return Err(call_error(
                "call_agent_not_yours",
                "Hand calls only to agents of your own Rooms.",
            ));
        }
        let agent_id = agent_id
            .map(str::to_owned)
            .or_else(|| session.focused_agent_id().map(str::to_owned))
            .ok_or_else(|| {
                call_error("call_agent_missing", "Name the agent that takes the call.")
            })?;
        let agent = self.owned.agent_store.get_agent(&agent_id)?;
        if agent.session_id() != session.id() || agent.archived() {
            return Err(call_error(
                "call_agent_missing",
                "That agent is not in this Room.",
            ));
        }
        if instruction.trim().is_empty() {
            return Err(call_error(
                "call_invalid_instruction",
                "Say what the agent should do on the call.",
            ));
        }
        Ok(AgentBinding {
            session_id: session.id().to_string(),
            agent_id,
            instruction: instruction.trim().to_string(),
            opening,
        })
    }

    /// A call starts its own agent turn: an agent that is working on something else would leave the caller in
    /// silence behind its queue, so it is refused before the call is answered.
    fn ensure_agent_free(&self, binding: &AgentBinding) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&binding.session_id)?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &binding.agent_id)
            .is_some()
        {
            return Err(call_error(
                "call_agent_turn_busy",
                "The agent is working on something else; answer the call yourself or choose another agent.",
            ));
        }
        Ok(())
    }

    /// Starts the bound agent's turn for the call (its prompt names the call and the rules).
    async fn submit_call_prompt(
        &self,
        binding: &AgentBinding,
        call: &CallSnapshot,
    ) -> Result<(), DaemonError> {
        let attachment = self
            .owned
            .ensure_agent_trigger_attachment(&binding.session_id)?;
        let prompt = crate::session::PromptQueueItem::new(
            self.owned.session_store.reserve_prompt_id(),
            &attachment,
            &binding.agent_id,
            call_prompt(call, binding),
            crate::session::PromptStatus::Queued,
        );
        let mut submission = self
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: binding.session_id.clone(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .await?;
        if let (
            crate::session::PromptSubmissionOutcome::Started { prompt },
            Some(runtime_dispatch),
        ) = (&submission.outcome, submission.dispatch.as_ref())
        {
            self.start_active_turn_with_trace_id(
                &runtime_dispatch.session_id,
                &runtime_dispatch.agent_id,
                prompt.id(),
                &runtime_dispatch.provider_run_id,
                "phone-call",
            );
        }
        if let Some(runtime_dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(runtime_dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(remote_dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(remote_dispatch);
        }
        Ok(())
    }

    /// Stores a call's audit row and transcript; a failed write is logged (the call goes on).
    pub(super) fn store_call(&self, call: &CallSnapshot, lines: &[CallTranscriptLine]) {
        if let Err(error) = self.owned.durable_state_store.save_call(call, lines) {
            crate::logging::warn_with_fields(
                "calls.history",
                "a call change was not stored",
                serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
            );
        }
    }

    /// Stores each changed call, rings for a new ringing one, closes the card of one that stopped ringing, and
    /// moves the `calls` resource.
    pub(crate) async fn publish_calls(&self, changed: Vec<CallSnapshot>) {
        // Calls the kernel ended by itself (an agent's voice that stopped) are stored and shown with the next publish.
        let mut changed = changed;
        changed.extend(self.owned.calls.take_unpublished());
        if changed.is_empty() {
            return;
        }
        for call in &changed {
            let mut call = call.clone();
            if matches!(call.state, CallState::Ended { .. }) {
                call.audit.tools_used = self.owned.calls.agent_tools_used(&call.call_id);
            }
            self.store_call(&call, &self.owned.calls.lines(&call.call_id, 0));
            if call.state == CallState::RingingIn {
                self.ring(&call);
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
        let copy = |key: &str, values: &[(&str, &str)]| card_copy(CALL_CARD_TYPE, key, values);
        let caller = call
            .number
            .clone()
            .unwrap_or_else(|| copy("unknown_caller", &[]));
        // Every client of the owner shows the card: it names the phone that rings, and its operation the kernel.
        let config = self.owned.config_projection.snapshot();
        let phone = config
            .machine_name()
            .unwrap_or_else(|| copy("this_phone", &[]));
        let interaction = RuntimeInteraction::for_kernel_operation(
            card_id(&call.call_id),
            format!(
                "{CALL_OPERATION_PREFIX}{}:{modem_id}:{modem_call_id}",
                config.daemon_id
            ),
            copy("title", &[("phone", &phone)]),
            copy("message", &[("caller", &caller), ("phone", &phone)]),
            vec![
                RuntimeInteractionChoice::new(
                    "answer",
                    copy("answer", &[]),
                    "answer",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new(
                    "decline",
                    copy("decline", &[]),
                    "decline",
                    Some(RuntimeInteractionChoiceStyle::Danger),
                ),
                RuntimeInteractionChoice::new(
                    "agent_answers",
                    copy("agent_answers", &[]),
                    "agent_answers",
                    None,
                ),
            ],
        )
        .with_timeout_sec(RING_CARD_SECONDS)
        // Agent answers may carry the instruction: a chip's text or the person's own words.
        .with_text_reply(crate::session::RuntimeInteractionCustomChoice::new(
            "instruction",
            copy("instruction_label", &[]),
            Some(copy("instruction_placeholder", &[])),
            Some(1),
            Some(MAX_INSTRUCTION_CHARS),
        ));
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
                    if calls.take_pending_remote_card(&call_id) {
                        calls.answer_for_remote(&call_id, actor).await
                    } else {
                        calls.answer(&call_id, actor).await
                    }
                }
                Some("decline") => calls.decline(&call_id, actor).await,
                Some("agent_answers") => {
                    state
                        .agent_answers_from_card(
                            &call_id,
                            resolution.reply.as_deref(),
                            &owner,
                            actor,
                        )
                        .await
                }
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

    /// "Agent answers" on the ringing card: the phone's agent takes the call with the instruction the person picked
    /// (the client's reply: a chip or free text; Screen it when none). When no agent can take it, the call keeps
    /// ringing and shows why, and publishing the still-ringing call raises its card again (a card closes on any
    /// answer).
    async fn agent_answers_from_card(
        &self,
        call_id: &str,
        reply: Option<&str>,
        owner: &str,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        let unavailable = |reason: &str| {
            crate::logging::warn_with_fields(
                "calls.card",
                "the person chose Agent answers and no agent could take the call",
                serde_json::json!({ "call_id": call_id, "reason": reason }),
            );
            self.owned
                .calls
                .mark_agent_unavailable(call_id, reason)
                .ok_or_else(|| call_error("call_not_ringing", "This call is no longer ringing."))
        };
        let Some(agent) = self.owned.calls.policy().default_agent else {
            return unavailable(NO_PHONE_AGENT);
        };
        // Without the person's words the choice's own reply comes back: no instruction, the first chip.
        let reply = reply
            .map(str::trim)
            .filter(|reply| !reply.is_empty() && *reply != "agent_answers");
        let (instruction, opening) = match reply {
            None => (
                AGENT_CHIPS[0].1.to_string(),
                Some(AGENT_CHIPS[0].2.to_string()),
            ),
            Some(reply) => match AGENT_CHIPS
                .iter()
                .find(|(chip, ..)| card_copy(CALL_CARD_TYPE, chip, &[]).eq_ignore_ascii_case(reply))
            {
                Some((_, instruction, opening)) => {
                    (instruction.to_string(), Some(opening.to_string()))
                }
                None => (reply.to_string(), None),
            },
        };
        let Ok(binding) = self.call_binding(
            owner,
            &agent.session_id,
            Some(&agent.agent_id),
            &instruction,
            opening,
        ) else {
            return unavailable(PHONE_AGENT_GONE);
        };
        if self.ensure_agent_free(&binding).is_err() {
            return unavailable(PHONE_AGENT_WORKING);
        }
        match self
            .owned
            .calls
            .answer_by_agent(call_id, binding.clone(), actor)
            .await
        {
            Ok((call, _)) => {
                self.submit_call_prompt(&binding, &call).await?;
                Ok(call)
            }
            Err(DaemonError::RelayTransport { code, .. }) if code == "call_agent_busy" => {
                unavailable(PHONE_AGENT_BUSY)
            }
            Err(error) => Err(error),
        }
    }

    /// Brings the calls in line with ModemManager after one of its signals.
    pub(crate) async fn reconcile_calls(&self, signal: ModemSignal) {
        // While no voice modem is watched (ModemManager or the SIM was not ready at start), every signal looks again:
        // the first call after the SIM unlock is not missed.
        if signal == ModemSignal::Modems
            || self.owned.calls.modem_state() == crate::local::CallModemState::NoModem
        {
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

#[cfg(test)]
mod card_copy_tests {
    use super::*;

    #[test]
    fn every_call_card_word_comes_from_the_registry() {
        for key in [
            "title",
            "message",
            "unknown_caller",
            "this_phone",
            "answer",
            "decline",
            "agent_answers",
            "instruction_label",
            "instruction_placeholder",
        ]
        .into_iter()
        .chain(AGENT_CHIPS.iter().map(|(chip, ..)| *chip))
        {
            assert!(
                crate::session::runtime_card_copy(CALL_CARD_TYPE, key).is_some(),
                "incoming_call copy `{key}`"
            );
        }
        for key in ["title", "message", "unknown_caller", "take_over", "decline"] {
            assert!(
                crate::session::runtime_card_copy("call_hand_over", key).is_some(),
                "call_hand_over copy `{key}`"
            );
        }
        assert_eq!(
            card_copy(
                CALL_CARD_TYPE,
                "message",
                &[("caller", "+4930"), ("phone", "mobian")]
            ),
            "+4930 is calling mobian."
        );
    }
}
