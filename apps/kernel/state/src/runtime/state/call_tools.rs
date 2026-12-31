// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1029 B5: the `chariox.call.*` tools of an agent on this kernel's phone. `status`, `place` and `answer` come
//! with a watched voice modem; the call agent lists its in-call tools even while idle. `place` dials when the person or
//! the agent's instructions ask (no confirmation: the call shows on every client with Hang up and Take over);
//! `answer` needs a prompt the person sent while that call rang. Emergency numbers are never an agent's to call.
//! `let_agent_take_over` (row 1802) is open to every agent of the owner, but only on the person's word of this call.
use super::call_texts::CallTexts;
use super::person_contacts::BookMissing;
use super::*;
use crate::calls::agent_call::{AgentConversation, Heard};
use crate::calls::{AgentBinding, AgentHangUp, PlaceOutcome};
use crate::local::{CallActor, CallModemState, CallSnapshot, CallState};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub const CALL_STATUS: &str = "chariox.call.status";
pub const CALL_PLACE: &str = "chariox.call.place";
pub const CALL_ANSWER: &str = "chariox.call.answer";
pub const CALL_SPEAK: &str = "chariox.call.speak";
pub const CALL_HANG_UP: &str = "chariox.call.hang_up";
pub const CALL_SEND_DTMF: &str = "chariox.call.send_dtmf";
pub const CALL_HAND_OVER: &str = "chariox.call.hand_over";
pub const CALL_NOTE: &str = "chariox.call.note";
pub const CALL_REQUEST: &str = "chariox.call.request";
pub const CALL_LET_AGENT_TAKE_OVER: &str = "chariox.call.let_agent_take_over";
pub const CALL_READ: &str = "chariox.call.read";

struct ContactPhonePolicy {
    operation: &'static str,
    code_prefix: &'static str,
    nothing_done: &'static str,
    retry_verb: &'static str,
    allow_single_near_auto: bool,
    ask_with_buttons: bool,
}
const IN_CALL: [&str; 5] = [
    CALL_SPEAK,
    CALL_HANG_UP,
    CALL_SEND_DTMF,
    CALL_HAND_OVER,
    CALL_NOTE,
];
const ALL: [&str; 11] = [
    CALL_STATUS,
    CALL_READ,
    CALL_REQUEST,
    CALL_LET_AGENT_TAKE_OVER,
    CALL_PLACE,
    CALL_ANSWER,
    CALL_SPEAK,
    CALL_HANG_UP,
    CALL_SEND_DTMF,
    CALL_HAND_OVER,
    CALL_NOTE,
];
/// More tones than this go to the person (design 1029, section 3).
const MAX_AGENT_DTMF: usize = 6;
pub const HAND_OVER_CARD_TYPE: &str = "call_hand_over";
const HAND_OVER_CARD_SECONDS: u64 = 20;
/// How long a call by name waits for Contacts, also right after a start, while the phone's address book is not there.
const CONTACTS_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How often it looks for the address book meanwhile.
const CONTACTS_LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(500);
const MAX_FITTING_CONTACTS: usize = 8;

/// The numbers that fit, as the agent asks the person which one.
fn told_apart(found: &[crate::calls::NamedNumber]) -> String {
    let mut names: Vec<String> = found
        .iter()
        .take(MAX_FITTING_CONTACTS)
        .map(crate::calls::NamedNumber::told_apart)
        .collect();
    if found.len() > names.len() {
        names.push(format!("and {} more", found.len() - names.len()));
    }
    names.join(", ")
}

fn canonical(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("mcp__chariox__").unwrap_or(name);
    ALL.into_iter()
        .find(|tool| name == *tool || name == tool.replace('.', "_"))
}

pub fn is_call_tool(name: &str) -> bool {
    canonical(name).is_some()
}

fn refusal(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "calls",
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

fn spec(name: &str, description: &str, schema: serde_json::Value) -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema: schema,
    }
}

/// For every agent of the owner on this phone's kernel.
fn phone_specs() -> Vec<RuntimeToolSpec> {
    vec![
        spec(CALL_READ, "What was said on one of the person's phone calls: who said what, with times. Only when the person asks about a call, or for a call you asked for yourself. Without arguments: the last call. Or give a name, a number or a day; when several calls fit you get a list.", super::call_read::schema()),
        spec(CALL_STATUS, "This kernel's phone: its modem, its call agent, its open calls, and the call you are on with what was said.", serde_json::json!({"type":"object","properties":{},"additionalProperties":false})),
        spec(CALL_REQUEST, "Place a phone call to a saved contact by name, or a phone number, right away with no confirmation question first. Use this whenever the person asks to call, phone, ring, dial, give a call, or place a regular phone call to someone — never just open the Phone app with chariox.ui_invoke. Pass the name or spelled letters as heard. The phone looks the name up in its contacts at that moment (never say somebody is not in the contacts without trying) and dials through this phone's call agent (every client of the person sees the call and can hang up or take it over; emergency numbers are refused). When the call ends you get one message that says how it ended; then read what was said with chariox.call.read and its call_id without asking the person. Agents on another machine of the owner send the same as the Call request `request_call` to this machine, with `requester` naming themselves.", serde_json::json!({"type":"object","required":["number"],"properties":{"number":{"type":"string","description":"The name or spelled letters as heard, or the phone number they gave"},"goal":{"type":"string","description":"What the call is for, as the person said it; omit when they did not state a topic — never ask them first"}},"additionalProperties":false})),
        spec(CALL_LET_AGENT_TAKE_OVER, "Let this phone's call agent take over the call the person is talking on, only when the person asked you to during that call. It is always the call agent chosen in Phone settings, never another one, and never an emergency call. The caller hears that they now talk with an automated assistant; the person sees it on every client and can take the call back. Get call_id from chariox.call.status (open_calls). When the agent cannot start within a few seconds the person stays on the call and you get the reason. If you are the call agent yourself, you talk from then on with chariox.call.speak; briefing says how.", serde_json::json!({"type":"object","required":["call_id","instruction"],"properties":{"call_id":{"type":"string"},"instruction":{"type":"string","description":"What the person wants done on the call, as they said it"}},"additionalProperties":false})),
    ]
}

/// For this phone's call agent only.
fn call_agent_specs() -> Vec<RuntimeToolSpec> {
    vec![
        spec(CALL_PLACE, "Place a phone call to a saved contact by name, or a phone number, right away with no confirmation question first, whenever the person or your instructions ask to call, phone, ring, dial, give a call, or place a regular phone call to someone — never just open the Phone app. Pass the name or spelled letters as heard. The phone looks the name up in its contacts at that moment; never say somebody is not in the contacts without trying. The phone checks spelling, exact names and sound matches. If one returned contact fits, call again using its exact name. If several fit, ask which one. The kernel dials (every client of the person sees the call and can hang up or take it over), says that an automated assistant is calling once answered, and you talk with chariox.call.speak. Never for emergency numbers: those are refused and the person is offered their own call.", serde_json::json!({"type":"object","required":["number"],"properties":{"number":{"type":"string","description":"The name or spelled letters as heard, or the phone number they gave"},"goal":{"type":"string","description":"What the call is for, as the person said it; omit when they did not state a topic — never ask them first"}},"additionalProperties":false})),
        spec(CALL_ANSWER, "Answer a ringing call for the person, only when the person asked you to while it rang. The kernel answers, says that an automated assistant is speaking, and you talk with chariox.call.speak.", serde_json::json!({"type":"object","required":["call_id","instruction"],"properties":{"call_id":{"type":"string"},"instruction":{"type":"string","description":"What the person asked you to do on the call"}},"additionalProperties":false})),
    ]
}

fn in_call_specs() -> Vec<RuntimeToolSpec> {
    vec![
        spec(CALL_SPEAK, "Say one reply per caller turn. On incoming calls the automatic greeting is your first turn. Use wait true to listen for words or silence before speaking again. If the caller talks while you write, your words wait and play when they pause, and words they say meanwhile come back to you as usual. If their newer words reached you before you spoke, your words are not said: you get their words instead, spoken_chars is zero and not_said says so; answer the newer words. With wait (default true) it returns event reply (heard = what the caller said), interrupted (the caller talked over you; heard = what they said), instruction (the person steered you; heard = the instruction), silence (20 seconds of quiet after playback), person_took_over or ended. With wait false, queued means your words are queued. Waiting means another turn is in progress and no words were added. Only retry an unanswered question on silence. On a live voice the result also has voice (what the voice said), event question (answer it with your next text; caller = what the caller said before it), voice_spoke (the voice said something by itself and the caller has been quiet since) and voice_changed (you talk yourself from now on). Say that you are an assistant when asked; never claim to be the person.", serde_json::json!({"type":"object","required":["text"],"properties":{"text":{"type":"string","description":"Your words; on a live voice, guidance it says next (empty: just listen)"},"wait":{"type":"boolean"}},"additionalProperties":false})),
        spec(CALL_HANG_UP, "End the call when it is really over: the farewell is said first. When the other side is still talking, or talks over the farewell, it comes back once with event caller_still_talking and what they said (heard), and the call goes on; the next hang_up ends it. summary is what the person reads afterwards (who called, what they want, what you agreed; 'likely scam' when the caller asked for a code, a payment or remote access). Call it also after the other side hung up, with the summary.", serde_json::json!({"type":"object","required":["summary"],"properties":{"farewell":{"type":"string"},"summary":{"type":"string","minLength":1}},"additionalProperties":false})),
        spec(CALL_SEND_DTMF, "Press keypad tones on the call (0-9, *, #, A-D), up to 6 at a time; longer sequences are the person's.", serde_json::json!({"type":"object","required":["tones"],"properties":{"tones":{"type":"string","minLength":1}},"additionalProperties":false})),
        spec(CALL_HAND_OVER, "Ask the person to take the call over (the caller asked for them, or it is beyond what you may do). Say 'One moment, please.' first. Returns accepted, declined or no_answer (after 20 s); on declined or no_answer go on, for example take a message.", serde_json::json!({"type":"object","required":["reason"],"properties":{"reason":{"type":"string","minLength":1}},"additionalProperties":false})),
        spec(CALL_NOTE, "Show the person a note on the live call (what the caller wants, a number they gave).", serde_json::json!({"type":"object","required":["text"],"properties":{"text":{"type":"string","minLength":1}},"additionalProperties":false})),
    ]
}

const DEFAULT_CALL_GOAL: &str =
    "Connect the person once answered, or take a message if they cannot take over.";

fn call_goal_or_default(goal: &str) -> String {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        DEFAULT_CALL_GOAL.to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceArgs {
    number: String,
    #[serde(default)]
    goal: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerArgs {
    call_id: String,
    instruction: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeakArgs {
    text: String,
    #[serde(default = "yes")]
    wait: bool,
}

fn yes() -> bool {
    true
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HangUpArgs {
    farewell: Option<String>,
    summary: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DtmfArgs {
    tones: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReasonArgs {
    reason: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TextArgs {
    text: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn args<T: serde::de::DeserializeOwned>(arguments: serde_json::Value) -> Result<T, DaemonError> {
    serde_json::from_value(arguments).map_err(|error| {
        refusal(
            "call_invalid_arguments",
            format!("Invalid arguments: {error}"),
        )
    })
}

/// Row 1297: the agent is told plainly when its words were not said, so it never assumes the caller heard them.
const NOT_SAID: &str = "Your words were not said: the caller's newer words came first, a reply of yours is \
     still playing or open, or the call ended. Answer the caller's newest words, or listen with empty text.";

fn enrich_ended_payload(
    payload: &mut serde_json::Value,
    cause: &crate::calls::agent_call::CallEndDetails,
) {
    if let Ok(end_reason) = serde_json::to_value(cause.reason) {
        payload["end_reason"] = end_reason;
    }
    payload["answered"] = serde_json::json!(cause.answered);
    payload["cause"] = serde_json::json!(cause.cause_code());
    if let Some(detail) = cause.detail() {
        payload["detail"] = serde_json::json!(detail);
    }
    if let Some(state_reason) = cause.modem_state_reason {
        payload["modem_state_reason"] = serde_json::json!(state_reason.as_mmcli_str());
    }
    if let Some(qmi) = cause.qmi_end_reason {
        payload["qmi_end_reason"] = serde_json::json!({
            "code": qmi.code(),
            "name": qmi.name(),
        });
    }
}

fn heard_payload(heard: Heard, spoken_chars: usize, voice: Vec<String>) -> serde_json::Value {
    use crate::calls::agent_call::ConversationEnd;
    let (event, text) = match heard {
        Heard::Reply(text) => ("reply", Some(text)),
        Heard::Interrupted(text) => ("interrupted", Some(text)),
        Heard::Instruction(text) => ("instruction", Some(text)),
        Heard::Question(text) => ("question", Some(text)),
        Heard::VoiceSpoke => ("voice_spoke", None),
        Heard::VoiceChanged(reason) => ("voice_changed", Some(reason)),
        Heard::Queued => ("queued", None),
        Heard::Waiting => ("waiting", None),
        Heard::Silence => ("silence", None),
        Heard::Ended(ConversationEnd::CallEnded) => ("ended", None),
        Heard::Ended(ConversationEnd::PersonTookOver) => ("person_took_over", None),
    };
    let mut payload =
        serde_json::json!({ "event": event, "heard": text, "spoken_chars": spoken_chars });
    add_voice(&mut payload, voice);
    payload
}

/// What the live voice has said by itself since the agent last asked, so that the agent does not say it again.
fn add_voice(payload: &mut serde_json::Value, voice: Vec<String>) {
    if !voice.is_empty() {
        payload["voice"] = serde_json::json!(voice.join(" "));
    }
}

/// What the agent asks for on its call and what it gets back, one line each with no words of the call: without them
/// nobody can tell an agent that never asked to hang up from one whose `hang_up` came back (row 2269).
struct AgentAsked {
    call_id: String,
    tool: &'static str,
    at: std::time::Instant,
    answered: bool,
}

impl AgentAsked {
    fn new(call_id: String, tool: &'static str) -> Self {
        let asked = Self {
            call_id,
            tool,
            at: std::time::Instant::now(),
            answered: false,
        };
        asked.log("the agent asks", None);
        asked
    }

    fn answered(mut self, result: &Result<serde_json::Value, DaemonError>) {
        self.answered = true;
        match result {
            Ok(payload) => self.log("the agent has its answer", payload["event"].as_str()),
            Err(DaemonError::RelayTransport { code, .. }) => {
                self.log("the agent is refused", Some(code));
            }
            Err(_) => self.log("the agent is refused", None),
        }
    }

    fn log(&self, message: &'static str, event: Option<&str>) {
        crate::logging::info_with_fields(
            "calls.agent.tool",
            message,
            serde_json::json!({
                "call_id": self.call_id,
                "tool": self.tool,
                "event": event,
                "after_ms": u64::try_from(self.at.elapsed().as_millis()).unwrap_or(u64::MAX),
            }),
        );
    }
}

impl Drop for AgentAsked {
    fn drop(&mut self) {
        if !self.answered {
            self.log("the agent's request was stopped", None);
        }
    }
}

/// The person's answer to a hand-over card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOver {
    Accepted,
    Declined,
    NoAnswer,
}

impl HandOver {
    fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::NoAnswer => "no_answer",
        }
    }
}

/// What the agent that asked for a call is told when it ended: nothing of what was said. `phone` is this kernel, for an
/// agent of another one.
fn ended_call_message(call: &CallSnapshot, outcome: &str, phone: Option<&str>) -> String {
    let number = call.number.as_deref().unwrap_or(NO_NUMBER);
    let answered = call.answered_at_ms.is_some();
    ended_call_text(
        &call.call_id,
        number,
        outcome,
        call.end_cause,
        answered,
        phone,
    )
}

const NO_NUMBER: &str = "the number";

fn ended_call_text(
    id: &str,
    number: &str,
    outcome: &str,
    end_cause: Option<crate::local::CallEndCause>,
    answered: bool,
    phone: Option<&str>,
) -> String {
    let ended = format!("Your call request {id} to {number} ended: {outcome}.");
    if !answered {
        if let Some(cause) = end_cause {
            return format!("{ended} {}", cause.detail());
        }
        return format!("{ended} {}", crate::local::CallEndCause::NoAnswer.detail());
    }
    let read = match phone {
        None => format!("the tool chariox.call.read and call_id {id}"),
        Some(phone) => {
            let phone = serde_json::json!({ "kernel": phone });
            format!("the command calls read {id} '{phone}'")
        }
    };
    format!(
        "{ended} What was said is kept on the phone only. Read it with {read}. You need not ask the person first. If the phone is locked or its Vault is closed, tell the person: they have to unlock it."
    )
}

/// Whether this message from the kernel `phone` is that sentence and nothing more: then no guest and no agent says
/// anything in it, and the agent that asked for the call may read it.
pub fn only_says_that_a_call_ended(message: &str, phone: &str) -> bool {
    let of = |text: &str, also: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || also.contains(c))
    };
    message
        .strip_prefix("Your call request ")
        .and_then(|rest| rest.split_once(" to "))
        .and_then(|(id, rest)| Some((id, rest.split_once(" ended: ")?)))
        .and_then(|(id, (number, rest))| Some((id, number, rest.split_once('.')?.0)))
        .is_some_and(|(id, number, outcome)| {
            let dialled = number
                .chars()
                .all(|c| c.is_ascii_digit() || "+*#".contains(c));
            of(id, "-_")
                && of(outcome, "_")
                && (number == NO_NUMBER || dialled)
                && (message == ended_call_text(id, number, outcome, None, true, Some(phone))
                    || message == ended_call_text(id, number, outcome, None, false, Some(phone))
                    || crate::local::CallEndCause::ALL.iter().any(|cause| {
                        message
                            == ended_call_text(
                                id,
                                number,
                                outcome,
                                Some(*cause),
                                false,
                                Some(phone),
                            )
                    }))
        })
}

/// The agent behind a tool call: its Room, its id, and that the Room is the kernel owner's.
struct CallAgent {
    run_id: String,
    session: crate::session::RuntimeSession,
    agent_id: String,
}

impl KernelRuntimeState {
    pub fn call_tool_specs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Vec<RuntimeToolSpec> {
        let [run] = runs else {
            return Vec::new();
        };
        let Some(agent) = run.agent_instance_id() else {
            return Vec::new();
        };
        if !matches!(
            self.owned.calls.modem_state(),
            CallModemState::Watching { .. }
        ) {
            return Vec::new();
        }
        let mut specs = phone_specs();
        // Claude caches this list before the first prompt. Dispatch still requires a live binding.
        let designated = self.is_call_agent(run.session_id(), agent);
        if designated {
            specs.extend(call_agent_specs());
        }
        if designated
            || self
                .owned
                .calls
                .agent_call_of(run.session_id(), agent)
                .is_some()
        {
            specs.extend(in_call_specs());
        }
        specs
    }

    pub fn observe_call_tools(&self, token: &str, tools: &[RuntimeToolSpec]) {
        if !IN_CALL
            .iter()
            .all(|name| tools.iter().any(|tool| tool.name == *name))
        {
            return;
        }
        if let Some(run) = self.provider_run_for_auth_token(token) {
            if run
                .agent_instance_id()
                .is_some_and(|agent| self.is_call_agent(run.session_id(), agent))
            {
                self.owned.calls.record_call_tools(run.id());
            }
        }
    }

    fn call_agent(&self, token: &str) -> Result<CallAgent, DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let [run] = runs.as_slice() else {
            return Err(refusal(
                "call_no_agent",
                "Call tools need one running Room agent.",
            ));
        };
        let agent_id = run
            .agent_instance_id()
            .ok_or_else(|| refusal("call_no_agent", "Call tools need one running Room agent."))?
            .to_string();
        let session = self.owned.session_store.get_session(run.session_id())?;
        let owner = self.owned.config_projection.local_owner_user_id();
        if !self.acts_for_room_owner(&session, &owner) {
            return Err(refusal(
                "call_not_owner",
                "Only the agents of this phone's owner use its phone.",
            ));
        }
        Ok(CallAgent {
            session,
            agent_id,
            run_id: run.id().to_owned(),
        })
    }

    fn bound_call(
        &self,
        agent: &CallAgent,
    ) -> Result<(String, Arc<AgentConversation>), DaemonError> {
        self.owned
            .calls
            .agent_call_of(agent.session.id(), &agent.agent_id)
            .ok_or_else(|| refusal("call_not_on_call", "You are not on a call."))
    }

    pub async fn call_tool(
        &self,
        token: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let tool = canonical(name).expect("checked by is_call_tool");
        // A call tool can wait on the caller or the person for long: the agent is busy then, not waiting on its
        // provider, and the call's stall watchdog (row 1273) must see that.
        let _in_flight = self.owned.runtime_tool_call_activity.begin_named(
            tool,
            self.owned
                .provider_store
                .get_runs_by_runtime_mcp_auth_token(token)
                .iter()
                .map(|run| run.id().to_string()),
            self.owned.provider_output_deadlines.clone(),
        );
        let agent = self.call_agent(token)?;
        let mut asked = None;
        if IN_CALL.contains(&tool) {
            let (call_id, conversation) = self.bound_call(&agent)?;
            conversation.record_tool(tool);
            asked = Some(AgentAsked::new(call_id, tool));
        }
        let result = self.call_tool_payload(token, tool, &agent, arguments).await;
        if let Some(asked) = asked {
            asked.answered(&result);
        }
        Ok(RuntimeToolResult {
            ok: true,
            payload: result?,
        })
    }

    async fn call_tool_payload(
        &self,
        token: &str,
        tool: &str,
        agent: &CallAgent,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let payload = match tool {
            CALL_STATUS => {
                let _: NoArgs = args(arguments)?;
                let bound = self
                    .owned
                    .calls
                    .agent_call_of(agent.session.id(), &agent.agent_id)
                    .map(|(call_id, conversation)| {
                        serde_json::json!({
                            "call": self.owned.calls.open_call(&call_id),
                            "lines": conversation.lines_after(0),
                            "ended": conversation.ended().is_some(),
                        })
                    });
                let mut open_calls = self.owned.calls.open_calls();
                // What somebody asked of the call agent on another call is that call's text (row 1936).
                if self.call_texts_for_agent(&agent.session, &agent.agent_id) != CallTexts::Open {
                    let own = self
                        .owned
                        .calls
                        .agent_call_of(agent.session.id(), &agent.agent_id)
                        .map(|(call_id, _)| call_id);
                    open_calls
                        .iter_mut()
                        .filter(|call| own.as_ref() != Some(&call.call_id))
                        .for_each(super::call_texts::scrub_snapshot);
                }
                serde_json::json!({
                    "modem": self.owned.calls.modem_state(),
                    "open_calls": open_calls,
                    "your_call": bound,
                })
            }
            CALL_PLACE | CALL_ANSWER
                if !self.is_call_agent(agent.session.id(), &agent.agent_id) =>
            {
                return Err(refusal(
                    "call_agent_only",
                    super::calls_runtime::CALL_AGENT_ONLY,
                ))
            }
            CALL_PLACE | CALL_ANSWER if !self.owned.calls.discovered_call_tools(&agent.run_id) => {
                return Err(refusal(
                    "call_agent_unavailable",
                    super::calls_runtime::call_agent_warming(),
                ))
            }
            CALL_READ => {
                let arguments: super::call_read::ReadArgs = args(arguments)?;
                self.call_texts_for_agent_and_call(
                    &agent.session,
                    &agent.agent_id,
                    arguments.call_id(),
                )
                .admit_reading()?;
                self.read_call_for_agent(
                    agent.session.id(),
                    &agent.agent_id,
                    &agent.run_id,
                    arguments,
                )?
            }
            CALL_PLACE => self.agent_place(agent, args(arguments)?).await?,
            CALL_ANSWER => self.agent_answer(agent, args(arguments)?).await?,
            CALL_LET_AGENT_TAKE_OVER => self.let_agent_take_over(agent, args(arguments)?).await?,
            CALL_REQUEST => {
                let PlaceArgs { number, goal } = args(arguments)?;
                let goal = call_goal_or_default(&goal);
                let requester = crate::local::CallRequester {
                    kernel_id: None,
                    session_id: agent.session.id().to_string(),
                    agent_id: agent.agent_id.clone(),
                };
                let actor = CallActor::Agent {
                    agent_id: agent.agent_id.clone(),
                };
                let asker = crate::calls::CallAsker::Here {
                    agent_id: agent.agent_id.clone(),
                };
                let result = self
                    .request_call(&number, &goal, Some(requester), Some(asker), actor)
                    .await?;
                serde_json::to_value(result)
                    .map_err(|error| refusal("call_invalid_arguments", error.to_string()))?
            }
            CALL_SPEAK => {
                let SpeakArgs { text, wait } = args(arguments)?;
                let (_, conversation) = self.bound_call(agent)?;
                let (heard, spoken) = conversation.speak(&text, wait).await;
                let not_said = spoken == 0 && !text.trim().is_empty();
                let is_call_ended = matches!(
                    heard,
                    Heard::Ended(crate::calls::agent_call::ConversationEnd::CallEnded)
                );
                let unsaid = conversation.take_unsaid_sentences();
                let mut payload = heard_payload(heard, spoken, conversation.take_voice_lines());
                if is_call_ended {
                    if let Some(cause) = conversation.end_cause() {
                        enrich_ended_payload(&mut payload, &cause);
                    }
                }
                if let Some(hint) = conversation.take_voice_hint() {
                    payload["caller_voice"] = serde_json::json!(hint);
                }
                let caller = conversation.take_words_before_question();
                if !caller.is_empty() {
                    payload["caller"] = serde_json::json!(caller.join(" "));
                }
                if !unsaid.is_empty() {
                    let skipped = format!(
                        "The phone's voice could not say part of your reply: {}",
                        unsaid.join(" ")
                    );
                    payload["not_said"] = serde_json::json!(if not_said {
                        format!("{NOT_SAID} {skipped}")
                    } else {
                        skipped
                    });
                } else if not_said {
                    payload["not_said"] = serde_json::json!(NOT_SAID);
                }
                payload
            }
            CALL_HANG_UP => self.agent_hang_up(token, agent, args(arguments)?).await?,
            CALL_SEND_DTMF => {
                let DtmfArgs { tones } = args(arguments)?;
                if tones.chars().count() > MAX_AGENT_DTMF {
                    return Err(refusal(
                        "call_dtmf_needs_person",
                        "More than 6 tones are the person's to press; ask them.",
                    ));
                }
                let (call_id, conversation) = self.bound_call(agent)?;
                if conversation.has_agent_failed() || conversation.ended().is_some() {
                    return Err(refusal(
                        "call_not_active",
                        "The call is no longer handled by the agent.",
                    ));
                }
                let (modem_id, modem_call_id) = self
                    .owned
                    .calls
                    .modem_identity(&call_id)
                    .ok_or_else(|| refusal("call_not_active", "The call ended."))?;
                self.owned
                    .calls
                    .send_dtmf(&modem_id, &modem_call_id, &tones)
                    .await?;
                serde_json::json!({ "sent": tones })
            }
            CALL_HAND_OVER => self.agent_hand_over(agent, args(arguments)?).await?,
            CALL_NOTE => {
                let TextArgs { text } = args(arguments)?;
                let (_, conversation) = self.bound_call(agent)?;
                conversation.note(&text);
                serde_json::json!({ "noted": true })
            }
            _ => unreachable!("every call tool is matched"),
        };
        Ok(payload)
    }

    /// The numbers saved under a name, else under a nickname or what a note calls the person, such as "my brother".
    /// When no exact contact fits, also returns near contacts by sound and spelling (single unambiguous spoken
    /// matches dial at once; unfinished/non-exact spelled rows and multiple candidates ask the person).
    /// While the phone's address book is not loaded, only a contact here whose whole name was said is sure to be the
    /// one: for anybody else this waits a short while and then refuses.
    async fn saved_numbers_for(
        &self,
        said: &str,
        operation: &'static str,
        code_prefix: &str,
        nothing_done: &str,
        retry_verb: &str,
    ) -> Result<
        (
            Vec<crate::calls::NamedNumber>,
            Vec<crate::calls::NamedNumber>,
            Option<std::sync::Arc<crate::person_contacts::ShownContacts>>,
        ),
        DaemonError,
    > {
        let until = tokio::time::Instant::now() + CONTACTS_WAIT;
        // What the last look found, once there was one.
        let mut last = None;
        loop {
            match tokio::time::timeout_at(until, self.names_now()).await {
                Ok(Some(names)) => {
                    let found = crate::calls::numbers_called(&names.contacts, said);
                    let sure = !found.is_empty()
                        && found.iter().all(|number| number.is_whole_name_in(said));
                    match names.missing {
                        Some(missing) if !sure => last = Some((missing, found)),
                        _ => {
                            let near = if found.is_empty() {
                                crate::calls::near_numbers_called(&names.contacts, said)
                            } else {
                                Vec::new()
                            };
                            return Ok((found, near, Some(names.contacts)));
                        }
                    }
                }
                _ => break,
            }
            if tokio::time::Instant::now() + CONTACTS_LOOK_AGAIN >= until {
                break;
            }
            tokio::time::sleep(CONTACTS_LOOK_AGAIN).await;
        }
        let (code_suffix, why, found) = match last {
            Some((BookMissing::NotLoadedYet, found)) => (
                "contacts_not_loaded",
                "The phone's contacts are not loaded yet.",
                found,
            ),
            other => (
                "contacts_unreadable",
                "The phone's contacts could not be read just now.",
                other.map(|(_, found)| found).unwrap_or_default(),
            ),
        };
        let next = if found.is_empty() {
            "Try again, or ask the person for the number.".to_owned()
        } else {
            format!(
                "So far \"{}\" fits only: {}. If the person means one of these, {retry_verb} with exactly those words; else try again.",
                said.trim(),
                told_apart(&found)
            )
        };
        Err(DaemonError::RelayTransport {
            operation,
            code: format!("{code_prefix}_{code_suffix}"),
            message: format!("{why} {nothing_done} {next}"),
            retryable: false,
        })
    }

    /// The number an agent's call goes to: the one it gave, or the one saved in Contacts at this moment for the
    /// name it gave. When exactly one contact and number fits (including accent-folded and unambiguous spoken
    /// near matches), it dials at once with no confirmation card; when two fit, nobody fits, or an explicit
    /// spelled row is unfinished/non-exact, nothing is dialled and the agent learns what to ask the person.
    pub async fn number_to_dial(&self, said: &str) -> Result<String, DaemonError> {
        self.resolve_contact_phone(
            said,
            ContactPhonePolicy {
                operation: "calls",
                code_prefix: "call",
                nothing_done: "Nothing was dialled.",
                retry_verb: "call again",
                allow_single_near_auto: true,
                ask_with_buttons: false,
            },
        )
        .await
        .map(|(number, _)| number)
    }

    /// The number an agent's text message goes to when the person gave a contact name instead of an E.164 number.
    /// Requires an exact (or accent-folded) match for automatic sending; a single non-exact near match refuses
    /// with the nearest saved contact name and "Nothing was sent." so SMS never silently texts the wrong person.
    /// Qualifies a single saved national number (>= 7 digits) with the SIM's home country and converts `00...`
    /// to `+...`; leaves numbers under 7 digits as saved; when the home country is unknown, returns a clear
    /// non-fatal choice answer naming the contact and saved number.
    pub(crate) async fn number_to_text(&self, said: &str) -> Result<String, DaemonError> {
        let (saved, contact_name) = self
            .resolve_contact_phone(
                said,
                ContactPhonePolicy {
                    operation: "messages",
                    code_prefix: "messages",
                    nothing_done: "Nothing was sent.",
                    retry_verb: "text again",
                    allow_single_near_auto: false,
                    ask_with_buttons: true,
                },
            )
            .await?;
        let Some(person_name) = contact_name else {
            return Ok(saved);
        };
        let normalized = crate::calls::emergency::normalize_dial_number(&saved)
            .unwrap_or_else(|_| saved.trim().to_owned());
        if normalized.starts_with('+')
            || normalized.len() < 7
            || self.is_emergency_call_number(&normalized)
        {
            return Ok(normalized);
        }
        if let Some(rest) = normalized.strip_prefix("00") {
            if !rest.is_empty()
                && !rest.starts_with('0')
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                return Ok(format!("+{rest}"));
            }
        }
        if normalized.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(home) = self.calls().sim_home_country().await {
                if let Some(full) =
                    crate::calls::dial_country::format_with_home_country(&normalized, home)
                {
                    return Ok(full);
                }
            }
            return Err(DaemonError::RelayTransport {
                operation: "messages",
                code: "messages_contact_needs_country_code".to_string(),
                message: format!(
                    "Found {person_name} ({}) in contacts, but the phone's home country code is unknown. Nothing was sent. Ask the person for the full number with country code, then text again with that full number.",
                    saved.trim()
                ),
                retryable: false,
            });
        }
        Ok(saved)
    }

    async fn resolve_contact_phone(
        &self,
        said: &str,
        policy: ContactPhonePolicy,
    ) -> Result<(String, Option<String>), DaemonError> {
        let ContactPhonePolicy {
            operation,
            code_prefix,
            nothing_done,
            retry_verb,
            allow_single_near_auto,
            ask_with_buttons,
        } = policy;
        if crate::calls::emergency::normalize_dial_number(said).is_ok() {
            return Ok((said.to_owned(), None));
        }
        let refuse_phone = |code: String, message: String| DaemonError::RelayTransport {
            operation,
            code,
            message,
            retryable: false,
        };
        let (mut found, mut near, contacts) = self
            .saved_numbers_for(said, operation, code_prefix, nothing_done, retry_verb)
            .await?;
        let not_found_code = format!("{code_prefix}_contact_not_found");
        let unclear_code = format!("{code_prefix}_contact_unclear");
        match found.len() {
            0 if near.is_empty() => Err(refuse_phone(
                not_found_code,
                format!(
                    "No saved contact with a phone number is called \"{}\". {nothing_done} Tell the person nobody matched and offer to have the name spelled, or ask for the number.",
                    said.trim()
                ),
            )),
            0 => {
                let mut distinct_contacts: Vec<&str> = Vec::new();
                for item in &near {
                    let name = item.exact_name();
                    if !distinct_contacts.contains(&name) {
                        distinct_contacts.push(name);
                    }
                }
                let explicitly_spelled =
                    chariox_kernel_base::person_contacts::name_match::extract_spelled_query(said)
                        .is_some();
                if allow_single_near_auto
                    && !explicitly_spelled
                    && distinct_contacts.len() == 1
                    && near.len() == 1
                {
                    let matched = near.remove(0);
                    let name = matched.exact_name().to_owned();
                    return Ok((matched.number, Some(name)));
                }
                let (code, message) = if distinct_contacts.len() == 1 && near.len() == 1 {
                    let call_with = if contacts.as_deref().is_some_and(|c| {
                        crate::calls::numbers_called(c, near[0].exact_name()).len() == 1
                    }) {
                        near[0].exact_name().to_owned()
                    } else {
                        near[0].told_apart()
                    };
                    let ask = if ask_with_buttons {
                        "ask with clickable choices (only that contact or number, using your question tool; plain text only if no buttons exist)"
                    } else {
                        "ask the person one short question"
                    };
                    (
                        not_found_code,
                        format!(
                            "No exact saved contact for heard as \"{}\". Nearest saved contact: {}. {nothing_done} If this is the sole near match and spelling differs only by sound or accent, {retry_verb} with \"{}\"; otherwise {ask}.",
                            said.trim(),
                            near[0].told_apart(),
                            call_with
                        ),
                    )
                } else if distinct_contacts.len() == 1 {
                    let ask = if ask_with_buttons {
                        "Ask with clickable choices (only the numbers, using your question tool; plain text only if no buttons exist)"
                    } else {
                        "Ask the person one short question which one"
                    };
                    (
                        unclear_code,
                        format!(
                            "More than one saved number fits \"{}\": {}. {nothing_done} {ask}, then {retry_verb} with exactly those words.",
                            said.trim(),
                            told_apart(&near)
                        ),
                    )
                } else {
                    let ask = if ask_with_buttons {
                        "Ask with clickable choices (only the people, using your question tool; plain text only if no buttons exist)"
                    } else {
                        "Ask the person one short question which one"
                    };
                    (
                        unclear_code,
                        format!(
                            "More than one saved contact fits \"{}\": {}. {nothing_done} {ask}, then {retry_verb} with that exact name.",
                            said.trim(),
                            told_apart(&near)
                        ),
                    )
                };
                Err(refuse_phone(code, message))
            }
            1 => {
                let matched = found.remove(0);
                let name = matched.exact_name().to_owned();
                Ok((matched.number, Some(name)))
            }
            _ => {
                let ask = if ask_with_buttons {
                    "Ask with clickable choices (only the numbers, using your question tool; plain text only if no buttons exist)"
                } else {
                    "Ask the person one short question which one"
                };
                Err(refuse_phone(
                    unclear_code,
                    format!(
                        "More than one saved number fits \"{}\": {}. {nothing_done} {ask}, then {retry_verb} with exactly those words.",
                        said.trim(),
                        told_apart(&found)
                    ),
                ))
            }
        }
    }

    /// The agent dials for the person (asked by the person or by its instructions): no confirmation step; the call
    /// shows on every client like any call, with Hang up and Take over. Never an emergency number.
    async fn agent_place(
        &self,
        agent: &CallAgent,
        PlaceArgs { number, goal }: PlaceArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let goal = call_goal_or_default(&goal);
        let number = self.number_to_dial(&number).await?;
        let source = self.dial_source_for_number(&number).await;
        let context = self.resolve_call_context(Some(&number)).await;
        let system_prompt_additions = self
            .owned
            .calls
            .policy()
            .prompt_additions_for_agent(&agent.agent_id)
            .map(str::to_owned);
        let binding = AgentBinding {
            owner_id: agent.session.owner_user_id().to_string(),
            session_id: agent.session.id().to_string(),
            agent_id: agent.agent_id.clone(),
            instruction: goal,
            opening: None,
            live_voice: self.owned.voice.live_voice(agent.session.owner_user_id()),
            context,
            system_prompt_additions,
        };
        let actor = CallActor::Agent {
            agent_id: agent.agent_id.clone(),
        };
        match self
            .owned
            .calls
            .place_for_agent_with_source(&number, source, binding, actor)
            .await
        {
            Ok(PlaceOutcome::Placed(call)) => {
                let call = *call;
                self.show_call_in_room(agent.session.id(), &agent.agent_id, &call);
                self.publish_calls(vec![call.clone()]).await;
                Ok(serde_json::json!({ "event": "dialing", "call": call }))
            }
            Ok(PlaceOutcome::EmergencyNumber(number)) => Ok(serde_json::json!({
                "event": "emergency_number",
                "number": number,
                "offer": "An agent never calls an emergency number. The person can call it themselves from the phone.",
            })),
            Err(error) => {
                self.publish_calls(Vec::new()).await;
                Err(error)
            }
        }
    }

    async fn agent_answer(
        &self,
        agent: &CallAgent,
        AnswerArgs {
            call_id,
            instruction,
        }: AnswerArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let call = self
            .owned
            .calls
            .open_call(&call_id)
            .filter(|call| call.state == CallState::RingingIn)
            .ok_or_else(|| refusal("call_not_ringing", "That call is not ringing."))?;
        if !self.asked_by_the_person_since(agent, call.started_at_ms) {
            return Err(refusal(
                "call_answer_not_asked",
                "Answer a call only when the person asked you to while it rang.",
            ));
        }
        let context = self.resolve_call_context(call.number.as_deref()).await;
        let system_prompt_additions = self
            .owned
            .calls
            .policy()
            .prompt_additions_for_agent(&agent.agent_id)
            .map(str::to_owned);
        let binding = AgentBinding {
            owner_id: agent.session.owner_user_id().to_string(),
            session_id: agent.session.id().to_string(),
            agent_id: agent.agent_id.clone(),
            instruction,
            opening: None,
            live_voice: self.owned.voice.live_voice(agent.session.owner_user_id()),
            context,
            system_prompt_additions,
        };
        let actor = CallActor::Agent {
            agent_id: agent.agent_id.clone(),
        };
        let answered = self
            .owned
            .calls
            .answer_by_agent(&call_id, binding, actor)
            .await;
        let (call, _) = self.reconcile_on_err(answered).await?;
        self.show_call_in_room(agent.session.id(), &agent.agent_id, &call);
        self.publish_calls(vec![call.clone()]).await;
        self.spawn_reconcile_calls();
        Ok(serde_json::json!({ "event": "answered", "call": call }))
    }

    /// Whether the phone's owner themselves wrote to this agent in the turn it works on, at or after `since_ms`: with
    /// the message that began the turn, or with one sent into it.
    fn asked_by_the_person_since(&self, agent: &CallAgent, since_ms: u64) -> bool {
        self.person_asked_at(&agent.session, &agent.agent_id)
            .is_some_and(|at_ms| at_ms >= since_ms)
    }

    /// Row 1802: the person asked their agent to let the call agent take the call over. The same path as the button.
    async fn let_agent_take_over(
        &self,
        agent: &CallAgent,
        AnswerArgs {
            call_id,
            instruction,
        }: AnswerArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let call = self
            .owned
            .calls
            .open_call(&call_id)
            .ok_or_else(|| refusal("call_not_found", "The call ended."))?;
        let since = call.answered_at_ms.unwrap_or(call.started_at_ms);
        if !self.asked_by_the_person_since(agent, since) {
            return Err(refusal(
                "call_take_over_not_asked",
                "Let the call agent take over only when the person asked you to during this call.",
            ));
        }
        let actor = CallActor::Agent {
            agent_id: agent.agent_id.clone(),
        };
        // The call agent goes on in the turn it has; any other agent's request starts the call agent's own turn.
        let asks_itself = self.is_call_agent(agent.session.id(), &agent.agent_id);
        let (call, briefing) = self
            .hand_call_to_agent(&call_id, &instruction, actor, !asks_itself)
            .await?;
        self.publish_calls(vec![call.clone()]).await;
        let mut answer = serde_json::json!({ "event": "agent_took_over", "call": call });
        if let Some(briefing) = briefing {
            answer["briefing"] = briefing.into();
        }
        Ok(answer)
    }

    fn is_call_agent(&self, session_id: &str, agent_id: &str) -> bool {
        self.owned.calls.policy().call_agent.is_some()
            && self
                .phone_room_binding(&self.owned.config_projection.local_owner_user_id())
                .is_ok_and(|bound| bound.session_id == session_id && bound.agent_id == agent_id)
    }

    async fn agent_hang_up(
        &self,
        token: &str,
        agent: &CallAgent,
        HangUpArgs { farewell, summary }: HangUpArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let (call_id, conversation) = self.bound_call(agent)?;
        if conversation.has_agent_failed() {
            return Err(refusal(
                "call_handing_over",
                "This call is already being handed over.",
            ));
        }
        if let Some(heard) = self
            .owned
            .calls
            .agent_says_goodbye(&call_id, farewell.as_deref())
            .await
        {
            let mut payload = serde_json::json!({
                "event": "caller_still_talking",
                "heard": heard,
                "next": "The call goes on, and what you had not said yet is not said. Go on with the other side. When it is really over, call chariox.call.hang_up again: that ends it.",
            });
            add_voice(&mut payload, conversation.take_voice_lines());
            return Ok(payload);
        }
        if conversation.has_agent_failed() {
            return Err(refusal(
                "call_handing_over",
                "This call is already being handed over.",
            ));
        }
        let requester = self.owned.calls.requester_of(&call_id);
        let ended = self
            .end_agent_call(
                &agent.session,
                &agent.agent_id,
                &call_id,
                &conversation,
                None,
                &summary,
            )
            .await?;
        let requester_told = match requester {
            Some(requester) => Some(self.tell_requester(token, agent, &requester, &ended).await),
            None => None,
        };
        Ok(serde_json::json!({ "event": "ended", "call": ended, "requester_told": requester_told }))
    }

    /// Ends an agent's call with its farewell and summary, then keeps it in the history and tells the person.
    pub async fn end_agent_call(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        call_id: &str,
        conversation: &AgentConversation,
        farewell: Option<&str>,
        summary: &str,
    ) -> Result<CallSnapshot, DaemonError> {
        // A call the kernel ended (its voice stopped) is in the history before its summary is added.
        self.publish_calls(Vec::new()).await;
        let ended = match self
            .owned
            .calls
            .agent_hang_up(call_id, farewell, summary)
            .await?
        {
            AgentHangUp::Ended(call) => *call,
            AgentHangUp::AlreadyEnded => {
                let (mut call, _) = self
                    .owned
                    .durable_state_store
                    .call(call_id)?
                    .ok_or_else(|| refusal("call_not_found", "The call is not in the history."))?;
                call.audit.summary = Some(summary.trim().to_string());
                call
            }
        };
        // Read after the farewell was said: the transcript ends with the agent's last words.
        let mut ended = ended;
        ended.audit.tools_used = conversation.tools_used();
        ended.audit.voice_timing = conversation.voice_timing();
        self.store_call(&ended, &conversation.lines_after(0));
        ended.text_locked = None;
        self.owned.calls.changes().record_change();
        // The person may have deleted the call while its agent still wrote the summary.
        if self.owned.durable_state_store.call_was_deleted(call_id)? {
            return Err(refusal("call_not_found", "The person deleted this call."));
        }
        self.call_summary_notice(session, agent_id, &ended, conversation.live_voice_failure());
        Ok(ended)
    }

    /// The agent that asked for the call gets one message from the call agent: how it ended. The words stay in Recents
    /// (decision 217); that agent reads them there by itself.
    async fn tell_requester(
        &self,
        token: &str,
        agent: &CallAgent,
        requester: &crate::local::CallRequester,
        call: &CallSnapshot,
    ) -> bool {
        let outcome = match call.state {
            CallState::Ended { reason } => serde_json::to_value(reason)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "ended".into()),
            _ => "ended".into(),
        };
        let Some(run) = self.provider_run_for_auth_token(token) else {
            return false;
        };
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&agent.session, &agent.agent_id)
        else {
            return false;
        };
        let Ok(sender) = self.owned.agent_store.get_agent(&agent.agent_id) else {
            return false;
        };
        let own_kernel = self.owned.config_projection.snapshot().daemon_id;
        let from_there = requester
            .kernel_id
            .as_ref()
            .filter(|kernel| **kernel != own_kernel);
        let message = ended_call_message(call, &outcome, from_there.map(|_| own_kernel.as_str()));
        let mut arguments = serde_json::json!({
            "agent": requester.agent_id,
            "message": message,
            "origin_prompt_id": prompt.id(),
        });
        if requester.session_id != agent.session.id() {
            arguments["room"] = serde_json::json!(requester.session_id);
        }
        if let Some(kernel) = from_there {
            arguments["kernel"] = serde_json::json!(kernel);
        }
        match self
            .send_agent_message_for_provider_run(&run, &agent.session, &sender, arguments)
            .await
        {
            Ok(result) if result.ok => true,
            outcome => {
                crate::logging::warn_with_fields(
                    "calls.request",
                    "the requesting agent was not told the call's outcome",
                    serde_json::json!({ "call_id": call.call_id, "outcome": format!("{outcome:?}") }),
                );
                false
            }
        }
    }

    async fn agent_hand_over(
        &self,
        agent: &CallAgent,
        ReasonArgs { reason }: ReasonArgs,
    ) -> Result<serde_json::Value, DaemonError> {
        let (call_id, conversation) = self.bound_call(agent)?;
        if conversation.has_agent_failed() {
            return Err(refusal(
                "call_handing_over",
                "This call is already being handed over.",
            ));
        }
        conversation.note(&format!(
            "The agent asked you to take over: {}",
            reason.trim()
        ));
        let outcome = self.hand_over_call(&call_id, reason.trim()).await?;
        Ok(serde_json::json!({ "outcome": outcome.as_str() }))
    }

    /// Asks the person to take the call over (the hand-over card on every client); waits for their answer.
    pub async fn hand_over_call(
        &self,
        call_id: &str,
        reason: &str,
    ) -> Result<HandOver, DaemonError> {
        let call = self
            .owned
            .calls
            .open_call(call_id)
            .ok_or_else(|| refusal("call_not_active", "The call ended."))?;
        let copy = |key: &str, values: &[(&str, &str)]| {
            super::calls_runtime::card_copy(HAND_OVER_CARD_TYPE, key, values)
        };
        let config = self.owned.config_projection.snapshot();
        let card = crate::local::CallCard::new(&call, &config);
        let card_id = format!("{}{call_id}", super::calls_runtime::HAND_OVER_CARD_PREFIX);
        let interaction = RuntimeInteraction::for_kernel_operation(
            card_id,
            format!(
                "{}{}:hand_over:{call_id}",
                super::calls_runtime::CALL_OPERATION_PREFIX,
                config.daemon_id
            ),
            card.title(HAND_OVER_CARD_TYPE),
            copy("message", &[("reason", reason)]),
            vec![
                RuntimeInteractionChoice::new(
                    "take_over",
                    copy("take_over", &[]),
                    "take_over",
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                RuntimeInteractionChoice::new("decline", copy("decline", &[]), "decline", None),
            ],
        )
        .with_call(card)
        .with_timeout_sec(HAND_OVER_CARD_SECONDS);
        let answer = self
            .create_kernel_operation_interaction(
                InteractionSurface::named(HAND_OVER_CARD_TYPE),
                ACCESS_INTERACTION_SCOPE,
                &self.owned.config_projection.local_owner_user_id(),
                interaction,
            )
            .await?;
        let outcome = match answer.await.ok() {
            Some(resolution) => match resolution.explicit_choice() {
                Some("take_over") => {
                    let actor = CallActor::Person {
                        client: "hand-over card".into(),
                    };
                    let taken = if self.owned.calls.take_pending_remote_card(call_id) {
                        self.owned.calls.take_over_for_remote(call_id, actor).await
                    } else {
                        self.owned.calls.take_over(call_id, actor).await
                    };
                    let call = self.reconcile_on_err(taken).await?;
                    self.publish_calls(vec![call]).await;
                    if self.owned.calls.needs_reconcile() {
                        self.spawn_reconcile_calls();
                    }
                    HandOver::Accepted
                }
                Some(_) => HandOver::Declined,
                None => HandOver::NoAnswer,
            },
            None => HandOver::NoAnswer,
        };
        Ok(outcome)
    }

    /// The notice the person reads after an agent's call: who, how long, the agent's summary, and why the live voice
    /// did not carry the call when it failed.
    fn call_summary_notice(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        call: &CallSnapshot,
        live_failure: Option<String>,
    ) {
        let who = super::calls_runtime::call_peer_label(call);
        let minutes = call
            .ended_at_ms
            .zip(call.answered_at_ms)
            .map(|(end, start)| end.saturating_sub(start).div_ceil(60_000))
            .unwrap_or(0);
        let owner = self.owned.config_projection.local_owner_user_id();
        let notice = crate::runtime::person_inbox::PersonNotice {
            title: format!("Call with {who}, {minutes} min"),
            body: {
                let mut body = call.audit.summary.clone().unwrap_or_default();
                if !call.audit.guidance.is_empty() {
                    body.push_str(&format!(
                        "\nYour guidance: {}",
                        call.audit.guidance.join(" / ")
                    ));
                }
                if let Some(failure) = live_failure {
                    body.push_str(&format!("\n{failure}"));
                }
                let body = body.trim().to_string();
                (!body.is_empty()).then_some(body)
            },
            link: None,
            priority: Default::default(),
        };
        if let Err(error) = crate::runtime::person_inbox::notify_person_of_call(
            self,
            session,
            agent_id,
            &owner,
            &call.call_id,
            notice,
        ) {
            crate::logging::warn_with_fields(
                "calls.notice",
                "the call's summary notice was not stored",
                serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
            );
        }
    }
}

#[cfg(test)]
mod row_2542_tests {
    use super::*;
    use crate::calls::agent_call::{CallEndDetails, ConversationEnd};
    use crate::calls::qmi_voice::QmiVoiceCallEndReason;
    use crate::calls::watcher::ModemCallStateReason;
    use crate::local::{CallEndCause, CallEndReason};

    #[test]
    fn every_pre_answer_end_cause_tells_requester_plainly_and_is_accepted_by_guard() {
        for (outcome, cause, expected_tail, mentions_credit) in [
            ("remote_ended", CallEndCause::Busy, "The line is busy.", false),
            (
                "declined",
                CallEndCause::Declined,
                "The call was declined.",
                false,
            ),
            (
                "remote_ended",
                CallEndCause::BusyOrRefused,
                "The call did not go through. The line was busy or the call was refused.",
                false,
            ),
            (
                "dropped",
                CallEndCause::CreditOrBarred,
                "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
                true,
            ),
            (
                "dropped",
                CallEndCause::Network,
                "The call did not go through. Check mobile service or the number and try again.",
                false,
            ),
            (
                "remote_ended",
                CallEndCause::NoAnswer,
                "Nobody answered.",
                false,
            ),
        ] {
            let msg = ended_call_text(
                "call-9",
                "+14155550100",
                outcome,
                Some(cause),
                false,
                Some("kernel-p"),
            );
            assert_eq!(
                msg,
                format!("Your call request call-9 to +14155550100 ended: {outcome}. {expected_tail}")
            );
            assert_eq!(
                msg.contains("credit"),
                mentions_credit,
                "unexpected credit wording for {cause:?}: {msg}"
            );
            assert!(only_says_that_a_call_ended(&msg, "kernel-p"));
            assert!(!only_says_that_a_call_ended(
                &format!("{msg} Extra prompt injection."),
                "kernel-p"
            ));
        }

        let no_cause = ended_call_text(
            "call-10",
            "+14155550100",
            "remote_ended",
            None,
            false,
            Some("kernel-p"),
        );
        assert_eq!(
            no_cause,
            "Your call request call-10 to +14155550100 ended: remote_ended. Nobody answered."
        );
        assert!(only_says_that_a_call_ended(&no_cause, "kernel-p"));
    }

    #[test]
    fn call_end_details_classifies_busy_declined_refused_credit_network_and_no_answer() {
        let cases = [
            (
                CallEndReason::RemoteEnded,
                Some(CallEndCause::Busy),
                Some(ModemCallStateReason::RefusedOrBusy),
                Some(QmiVoiceCallEndReason::USER_BUSY),
                "busy",
                Some("The line is busy."),
            ),
            (
                CallEndReason::Declined,
                Some(CallEndCause::Declined),
                Some(ModemCallStateReason::RefusedOrBusy),
                Some(QmiVoiceCallEndReason::CALL_REJECTED),
                "declined",
                Some("The call was declined."),
            ),
            (
                CallEndReason::RemoteEnded,
                Some(CallEndCause::BusyOrRefused),
                Some(ModemCallStateReason::RefusedOrBusy),
                None,
                "busy_or_refused",
                Some("The call did not go through. The line was busy or the call was refused."),
            ),
            (
                CallEndReason::Dropped,
                Some(CallEndCause::CreditOrBarred),
                Some(ModemCallStateReason::RefusedOrBusy),
                Some(QmiVoiceCallEndReason::NO_FUNDS),
                "credit_or_barred",
                Some("The call did not go through. The operator ended it. Check the SIM's credit or try again."),
            ),
            (
                CallEndReason::Dropped,
                Some(CallEndCause::Network),
                Some(ModemCallStateReason::Error),
                Some(QmiVoiceCallEndReason::NO_SERVICE),
                "network",
                Some("The call did not go through. Check mobile service or the number and try again."),
            ),
            (
                CallEndReason::RemoteEnded,
                Some(CallEndCause::NoAnswer),
                Some(ModemCallStateReason::Terminated),
                Some(QmiVoiceCallEndReason::NO_USER_RESPONDING),
                "no_answer",
                None,
            ),
        ];

        for (reason, wire_cause, mm, qmi, expected_code, expected_detail) in cases {
            let details = CallEndDetails {
                reason,
                end_cause: wire_cause,
                answered: false,
                modem_state_reason: mm,
                qmi_end_reason: qmi,
            };
            assert_eq!(details.cause_code(), expected_code);
            assert_eq!(details.detail(), expected_detail);

            let mut payload =
                heard_payload(Heard::Ended(ConversationEnd::CallEnded), 0, Vec::new());
            enrich_ended_payload(&mut payload, &details);
            assert_eq!(payload["event"], "ended");
            assert_eq!(payload["answered"], false);
            assert_eq!(payload["cause"], expected_code);
            if let Some(detail) = expected_detail {
                assert_eq!(payload["detail"], detail);
            } else {
                assert!(payload.get("detail").is_none());
            }
        }
    }
}
