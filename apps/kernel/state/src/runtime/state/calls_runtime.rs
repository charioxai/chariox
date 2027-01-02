// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1029: the person's phone calls. The call watcher follows ModemManager; a ringing call is one card on the
//! kernel-wide board (every client of the owner and the Inbox) until it is answered, declined or ends. Every change
//! is stored in the call history and moves the `calls` kernel resource.
use super::person_contacts::BookMissing;
use super::*;
use crate::calls::watcher::{follow_modem_manager, installed, ModemSignal};
use crate::calls::{AgentBinding, PlaceOutcome};
use crate::local::{
    CallActor, CallAgentRemedy, CallAgentUnavailable, CallCommand, CallHandlerChoice, CallResult,
    CallServiceStatus, CallSnapshot, CallState, CallTranscriptLine, OpenCall,
    CALL_HISTORY_MAX_LIMIT,
};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use std::borrow::Cow;

/// A ringing call's card closes with the call; this only bounds a card whose call end was never seen.
const RING_CARD_SECONDS: u64 = 180;
/// How often the open ringing card looks whether the call agent can answer, when no call changed.
const AGENT_OFFER_LOOK: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a search for the voice modem that got no answer waits before each repeat.
const MODEM_SEARCH_PAUSES: [std::time::Duration; 5] = [
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
    std::time::Duration::from_secs(8),
    std::time::Duration::from_secs(16),
];
pub const CALL_CARD_TYPE: &str = "incoming_call";
pub const CALL_OPERATION_PREFIX: &str = "call:";
/// Why the call agent cannot take a call (refusals, the ringing call's `agent_unavailable` and the status).
pub fn no_call_agent() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_none")
}
fn call_agent_not_set_up() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_not_set_up")
}
fn call_agent_other_owner() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_other_owner")
}
fn call_agent_gone() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_gone")
}
fn call_agent_on_call() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_on_call")
}
fn call_agent_working() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_working")
}
fn registered_words(card: &str, key: &str) -> &'static str {
    crate::session::runtime_card_copy(card, key)
        .unwrap_or_else(|| panic!("card {card} has no registered copy `{key}`"))
}

/// A fresh start and the first discovery: progress, not a failure.
pub fn call_agent_warming() -> &'static str {
    registered_words(CALL_CARD_TYPE, "agent_start_progress")
}

/// Why the call agent could not start, in the registered words (`docs/runtime-card-types.json`).
fn start_block_reason(
    block: crate::calls::CallAgentStartBlock,
) -> (&'static str, Option<CallAgentRemedy>) {
    use crate::calls::CallAgentStartBlock as Block;
    let remedy = match block {
        Block::AccountUnverified | Block::SignInExpired => CallAgentRemedy::Accounts,
        _ => CallAgentRemedy::CallAgent,
    };
    let (card, key) = match block {
        Block::VaultLocked => ("vault_unlock", "phone_start_locked"),
        Block::AccountGone => (CALL_CARD_TYPE, "agent_start_account_gone"),
        Block::AccountUnverified => (CALL_CARD_TYPE, "agent_start_account_unverified"),
        Block::SignInExpired => (CALL_CARD_TYPE, "agent_start_sign_in_expired"),
        Block::UsageExhausted => (CALL_CARD_TYPE, "agent_start_usage_exhausted"),
        Block::NoPhoneControls => (CALL_CARD_TYPE, "agent_start_no_phone_controls"),
        Block::Failed => (CALL_CARD_TYPE, "agent_start_failed"),
    };
    (registered_words(card, key), Some(remedy))
}

/// Every other agent that tries to answer or place a call (Miguel 12-11: one call agent per phone).
pub const CALL_AGENT_ONLY: &str = "Only this phone's call agent answers and places calls. Ask it with chariox.call.request (number and goal).";
/// The name a call agent without an alias of its own goes by.
const CALL_AGENT_NAME: &str = "Call agent";
const MAX_INSTRUCTION_CHARS: usize = 500;
/// The ringing card's answers in the audit row.
const RINGING_CARD_CLIENT: &str = "ringing card";
/// Bounded wait for the contacts' first read, so a slow disk never delays pickup by the agent.
const CONTACTS_LOOKUP_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(750);

/// How soon an open call without a name looks again while the phone's address book is not loaded, and while it does not
/// answer.
const CONTACTS_NOT_LOADED_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
const CONTACTS_UNREADABLE_RETRY: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a ringing call waits for the call agent to finish its turn for the call before. The agent still writes its
/// summary then: on 35 real calls that turn ended within 7 s of the voice in 30, after 9.6 s in one and after 27 to 47 s
/// in four. The person can take or decline the call all the time.
const CALL_BEFORE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// Human-readable peer label for notifications: `"Name (number)"`, `"Name"`, `"number"`, or `"an unknown caller"`.
pub fn call_peer_label(call: &CallSnapshot) -> String {
    let contact = call
        .contact_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let number = call
        .number
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (contact, number) {
        (Some(name), Some(num)) => format!("{name} ({num})"),
        (Some(name), None) => name.to_owned(),
        (None, Some(num)) => num.to_owned(),
        (None, None) => "an unknown caller".to_owned(),
    }
}

/// The agent's hand-over card of a call: `call-hand-over-<call id>`.
pub const HAND_OVER_CARD_PREFIX: &str = "call-hand-over-";

/// Whether an inbox interaction card is a live call card shown on the phone call screen
/// (ringing call or agent hand-over request).
pub fn is_call_card(card_type: &str) -> bool {
    matches!(
        card_type,
        CALL_CARD_TYPE | super::call_tools::HAND_OVER_CARD_TYPE
    )
}

/// Whether a locked phone screen may send this `RespondToInteraction` choice for a live call card.
pub fn answerable_while_locked(card_id: &str, choice_id: &str) -> bool {
    if card_id.starts_with(RINGING_CARD_PREFIX) {
        matches!(choice_id, "answer" | "decline" | "agent_answers")
    } else {
        card_id.starts_with(HAND_OVER_CARD_PREFIX) && matches!(choice_id, "take_over" | "decline")
    }
}

/// A live call card as the phone's own locked screen gets it: only the choices it may answer, and
/// for `call_hand_over` without the agent's reason (which describes what was said in the call).
/// Returns `None` for every non-call card.
pub fn call_card_while_locked(mut card: RuntimeInteraction) -> Option<RuntimeInteraction> {
    if !is_call_card(card.card_type()) {
        return None;
    }
    let card_id = card.id().to_owned();
    card.retain_choices(|choice| answerable_while_locked(&card_id, choice.id()));
    if card.card_type() == super::call_tools::HAND_OVER_CARD_TYPE {
        let request = card_copy(
            super::call_tools::HAND_OVER_CARD_TYPE,
            "message",
            &[("reason", "")],
        );
        card = card.with_message(request.trim_end().to_owned());
    }
    Some(card)
}

/// A request from the phone's own client: its local socket, a connection from the same machine,
/// or a terminal client whose public-key thumbprint was previously verified as this device's own
/// screen (for example when the phone kiosk falls back over the Cloud relay).
pub fn from_the_phone(
    device: &crate::device::DeviceServices,
    command: &crate::runtime::command::KernelCommand,
) -> bool {
    command.same_computer
        || command.source == crate::runtime::command::KernelCommandSource::LocalCli
        || (matches!(
            command.caller.connection_class,
            None | Some(crate::local::KernelConnectionClass::Terminal)
        ) && command
            .caller
            .public_key_thumbprint
            .as_deref()
            .is_some_and(|thumbprint| device.is_device_screen_thumbprint(thumbprint)))
}

/// Records whether a ringing or hand-over card answer came from a remote client (`!from_the_phone`)
/// so the call service routes audio over the relay instead of the phone handset (row 1052).
pub fn note_call_card_answer_origin(
    calls: &crate::calls::CallService,
    device: &crate::device::DeviceServices,
    command: &crate::runtime::command::KernelCommand,
    interaction_id: &str,
    choice_id: &str,
) {
    if let Some(call_id) = interaction_id.strip_prefix("call-ring-") {
        if choice_id == "answer" {
            calls.mark_pending_remote_card(call_id, !from_the_phone(device, command));
        }
    } else if let Some(call_id) = interaction_id.strip_prefix(HAND_OVER_CARD_PREFIX) {
        if choice_id == "take_over" {
            calls.mark_pending_remote_card(call_id, !from_the_phone(device, command));
        }
    }
}

pub use chariox_kernel_base::local::api::call_card_copy as card_copy;

const RINGING_CARD_PREFIX: &str = "call-ring-";

fn card_id(call_id: &str) -> String {
    format!("{RINGING_CARD_PREFIX}{call_id}")
}

fn ringing_call_id(card: &RuntimeInteraction) -> Option<&str> {
    if card.card_type() != CALL_CARD_TYPE {
        return None;
    }
    card.id().strip_prefix(RINGING_CARD_PREFIX)
}

pub fn log_card_raised(card: &RuntimeInteraction) {
    if let Some(call_id) = ringing_call_id(card) {
        crate::logging::info_with_fields(
            "calls.card",
            "incoming_call raised",
            serde_json::json!({ "call_id": call_id, "card_id": card.id() }),
        );
    }
}

pub fn log_card_choice(
    card: &RuntimeInteraction,
    choice: &str,
    caller: Option<&crate::runtime::command::KernelCaller>,
) {
    if !matches!(choice, "answer" | "decline" | "agent_answers") {
        return;
    }
    if let Some(call_id) = ringing_call_id(card) {
        crate::logging::info_with_fields(
            "calls.card",
            "incoming_call choice taken",
            serde_json::json!({
                "call_id": call_id, "card_id": card.id(), "choice": choice,
                "client_class": caller.map(|client| &client.caller_kind),
                "connection_class": caller.and_then(|client| client.connection_class),
            }),
        );
    }
}

fn log_card_closed(call_id: &str, reason: &'static str) {
    crate::logging::info_with_fields(
        "calls.card",
        "incoming_call closed",
        serde_json::json!({ "call_id": call_id, "card_id": card_id(call_id), "reason": reason }),
    );
}

fn call_error(code: &str, message: &str) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "calls",
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

fn call_agent_setup_error(error: &dyn std::fmt::Display, message: &str) -> DaemonError {
    crate::logging::warn_with_fields(
        "calls.agent",
        "the call agent could not be set up",
        serde_json::json!({ "error": error.to_string() }),
    );
    call_error("call_agent_not_set_up", message)
}

fn call_agent_account_subject(provider: &str) -> Cow<'static, str> {
    match crate::provider::provider_descriptor_for_launch_id(provider) {
        Some(descriptor) => Cow::Owned(format!("this {} account", descriptor.display_name)),
        None => Cow::Borrowed("this account"),
    }
}

fn call_agent_setup_error_message(
    provider: &str,
    error: &DaemonError,
    fallback: &'static str,
) -> Cow<'static, str> {
    let subject = call_agent_account_subject(provider);
    let subject_cap = || {
        let mut chars = subject.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => "This account".to_string(),
        }
    };
    match error {
        DaemonError::LocalTransport {
            operation: "resolve agent model",
            message,
        } if message.contains("offers no models") => Cow::Owned(format!(
            "{} offers no models on this phone. Check the account in Accounts or choose another provider in Phone settings.",
            subject_cap()
        )),
        DaemonError::LocalTransport {
            operation: "resolve agent model",
            message,
        } if message.starts_with("unknown model ") => Cow::Owned(format!(
            "{} does not offer the chosen model on this phone. Choose an available model in Phone settings.",
            subject_cap()
        )),
        DaemonError::LocalTransport {
            operation: "resolve agent model",
            message,
        } if message.contains("is still loading") => Cow::Owned(format!(
            "The model list for {subject} is still loading. Try again in a moment."
        )),
        DaemonError::LocalTransport {
            operation: "resolve agent model",
            message,
        } if message.starts_with("unsupported service tier ") => Cow::Owned(format!(
            "{} does not support the chosen service tier on this phone. Choose another model in Phone settings.",
            subject_cap()
        )),
        DaemonError::LocalTransport {
            operation: "resolve agent model",
            ..
        } => Cow::Owned(format!(
            "This phone could not read the model list for {subject}. Check the account in Accounts and try again."
        )),
        DaemonError::LocalTransport { operation, .. }
            if *operation == crate::provider::OPENCODE_CATALOG_START =>
        {
            Cow::Borrowed(
                "This phone could not start OpenCode to read its models. Check OpenCode in Accounts and try again.",
            )
        }
        DaemonError::LocalTransport {
            operation: "update agent profile",
            message,
        } if message.contains("active turn")
            || message.contains("queued work")
            || message.contains("profile change in progress") =>
        {
            Cow::Borrowed("The call agent is busy right now. Try again when the agent is free.")
        }
        _ => Cow::Borrowed(fallback),
    }
}

fn call_agent_setup_error_for_choice(
    choice: &crate::calls::CallAgentChoice,
    error: &DaemonError,
    fallback: &'static str,
) -> DaemonError {
    let message = call_agent_setup_error_message(&choice.provider, error, fallback);
    call_agent_setup_error(error, &message)
}

/// Keep a new Room out of the previous owner's files, even if its binding was cleared.
fn new_phone_folder() -> Result<String, std::io::Error> {
    let home = crate::runtime::room_list_launch_directory::user_home_directory()
        .ok_or_else(|| std::io::Error::other("no home directory"))?;
    let mut folder = home.join("Phone");
    let mut number = 1;
    loop {
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder.display().to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && folder.is_dir() => {
                number += 1;
                folder = home.join(format!("Phone-{number}"));
            }
            Err(error) => return Err(error),
        }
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

/// The call agent now: its name, the agent when it can take a call, and why not when it cannot.
struct CallAgentNow {
    name: String,
    bound: Option<crate::calls::CallAgentRef>,
    refusal: Option<Refusal>,
}

/// Why the call agent cannot take a call, and the settings page that helps.
struct Refusal {
    reason: Cow<'static, str>,
    remedy: Option<CallAgentRemedy>,
}

impl From<Refusal> for CallAgentUnavailable {
    fn from(refusal: Refusal) -> Self {
        Self {
            reason: refusal.reason.into(),
            remedy: refusal.remedy,
        }
    }
}

/// The card text for a call the agent did not get because the phone's microphone would have stayed on in it.
const MICROPHONE_ON_WORDS: &str = "agent_microphone_on";

/// The words for a call that takes away the phone's internet, for a ringing call or one the person is on.
fn no_internet(ringing: bool) -> Refusal {
    Refusal {
        reason: registered_words(
            CALL_CARD_TYPE,
            if ringing {
                "agent_no_data"
            } else {
                "agent_no_data_in_call"
            },
        )
        .into(),
        remedy: Some(CallAgentRemedy::Wifi),
    }
}

/// What the ringing card says about the call agent.
enum CallAgentOffer {
    Can,
    /// The call already waits for the agent, so it is not offered a second time.
    Waits,
    Cannot(CallAgentUnavailable),
}

/// The ringing card with "Let agent answer" when the call agent can take the call, else with why it cannot.
fn offer_call_agent(card: RuntimeInteraction, offer: CallAgentOffer) -> RuntimeInteraction {
    let copy = |key: &str| card_copy(CALL_CARD_TYPE, key, &[]);
    let call = card.call().cloned();
    let mut card = card.without_choice("agent_answers");
    if matches!(offer, CallAgentOffer::Can) {
        card = card
            .with_choice(RuntimeInteractionChoice::new(
                "agent_answers",
                copy("agent_answers"),
                "agent_answers",
                None,
            ))
            // Agent answers may carry the instruction: a chip's text or the person's own words.
            .with_text_reply(crate::session::RuntimeInteractionCustomChoice::new(
                "instruction",
                copy("instruction_label"),
                Some(copy("instruction_placeholder")),
                Some(1),
                Some(MAX_INSTRUCTION_CHARS),
            ));
    }
    match call {
        Some(call) => card.with_call(crate::local::CallCard {
            agent_unavailable: match offer {
                CallAgentOffer::Cannot(why) => Some(why),
                CallAgentOffer::Can | CallAgentOffer::Waits => None,
            },
            ..call
        }),
        None => card,
    }
}

impl CallAgentNow {
    fn refused(
        name: String,
        reason: impl Into<Cow<'static, str>>,
        remedy: Option<CallAgentRemedy>,
    ) -> Self {
        Self {
            name,
            bound: None,
            refusal: Some(Refusal {
                reason: reason.into(),
                remedy,
            }),
        }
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

/// The agent's part on the phone's own voice. Every call to a tool before the reply is time the caller waits in
/// silence (row 1334: a note before the reply cost 0.6 s), so the reply comes first.
const PHONE_VOICE_ROLE: &str = "The phone has already told the other side that they are talking to an automated \
     assistant. Talk only through chariox.call.speak (wait returns what the caller says next). Reply to the caller \
     first, in one short chariox.call.speak; only after that, show the person notes with chariox.call.note. Use \
     chariox.call.hand_over when the caller needs the person, and when the call is really over end it with \
     chariox.call.hang_up {farewell, summary}: the summary is what the person reads afterwards.";

/// The agent's part while a live voice talks with the other side.
const LIVE_VOICE_ROLE: &str = "A live voice talks with the other side for you: it has said that they are talking to an automated \
     assistant, and it answers them by itself. You supervise it. chariox.call.speak with wait returns what the \
     caller said (heard) with what the voice answered (voice). The voice answers every caller turn, so most of \
     the time pass empty text and just listen. Pass text only to steer it (a fact it lacks, a correction, what to \
     ask or say next), never your own answer to the caller and never a repeat of the voice: it says your \
     guidance in its own words in its next answer, or in the next pause; it never cuts the voice off. Event question: the voice asks you something it cannot answer; \
     your next chariox.call.speak text is the answer it gives. Event voice_changed: the live voice stopped and \
     from then on you talk yourself, one reply per caller turn. Show the person notes with chariox.call.note, \
     use chariox.call.hand_over when the caller needs the person, and when the call is really over end it with \
     chariox.call.hang_up {farewell, summary}: the summary is what the person reads afterwards. Only you can end \
     the call, the voice cannot: once the caller has said goodbye and the voice has too, do not listen again, \
     hang up at once, without a farewell. Event voice_spoke: the voice said something and the caller stays quiet; hang up in \
     the same way when it was a goodbye, else listen again. Give a farewell only when the voice has not said goodbye.";

fn looks_like_raw_agent_id(label: &str) -> bool {
    let trimmed = label.trim();
    trimmed.len() > 6
        && trimmed
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("agent-"))
        && trimmed[6..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn plain_requester_label(candidate: Option<&str>) -> String {
    match candidate.map(str::trim) {
        Some(name) if !name.is_empty() && !looks_like_raw_agent_id(name) => name.to_owned(),
        _ => "another assistant".to_owned(),
    }
}

fn call_heading(call: &CallSnapshot) -> String {
    let who = call_peer_label(call);
    match call.direction {
        crate::local::CallDirection::Incoming => format!("Phone call from {who}"),
        crate::local::CallDirection::Outgoing => format!("Phone call to {who}"),
    }
}

/// The prompt that starts the bound agent's turn: that one turn is the call. On a live voice the agent supervises:
/// the voice talks, the agent follows, steers and answers its questions.
fn call_prompt(
    call: &CallSnapshot,
    binding: &AgentBinding,
    live: bool,
    requested_by: Option<&str>,
) -> String {
    let how = call_heading(call);
    let owner = binding.context.owner_label();
    let role = if live {
        LIVE_VOICE_ROLE
    } else {
        PHONE_VOICE_ROLE
    };
    let context_block = binding
        .context
        .call_agent_context_block(call.number.as_deref());
    let messages_guidance = format!(
        "Messages and requests: when the caller wants to leave a message, callback, or appointment/meeting request, \
         gladly take down who called, what they want, any preferred time, and a callback number without agreeing to \
         anything or sharing {owner}'s schedule or private details. Include the full message or request in your \
         chariox.call.hang_up summary (which delivers a notification to {owner}); only call chariox.notify_person \
         directly if something urgent must reach {owner} mid-call."
    );
    let system_prompt =
        crate::calls::compose_call_agent_system_prompt(binding.system_prompt_additions.as_deref());
    let instruction_line = match requested_by.map(str::trim).filter(|who| !who.is_empty()) {
        Some(who) => format!("Requested by {who}: {}", binding.instruction),
        None => binding.instruction.clone(),
    };
    format!(
        "{how} (call {}). {}{}\n\n{context_block}\n\nYou are on the call now. {role}\n\n{messages_guidance}\n\n{system_prompt}",
        call.call_id,
        instruction_line,
        if call.audit.guidance.is_empty() {
            String::new()
        } else {
            format!(
                "\nThe person's guidance while it rang (never say it to the caller): {}",
                call.audit.guidance.join(" / ")
            )
        },
    )
}

/// Continuation prompt when a call agent's turn stalled transiently (slow network / stream ended
/// early) while the call is still active, preserving the original instructions and transcript.
pub fn call_recovery_prompt(
    call: &CallSnapshot,
    binding: &AgentBinding,
    live: bool,
    lines: &[CallTranscriptLine],
    attempt: u8,
) -> String {
    let base = call_prompt(call, binding, live, None);
    let max_retries = crate::calls::agent_call::MAX_CALL_AGENT_TURN_RETRIES;
    let recent_start = lines.len().saturating_sub(24);
    let transcript = lines[recent_start..]
        .iter()
        .filter_map(|line| {
            let text = line.text.trim();
            if text.is_empty() {
                return None;
            }
            let speaker = match line.speaker {
                crate::local::CallTranscriptSpeaker::Caller => "Caller",
                crate::local::CallTranscriptSpeaker::Agent => "Assistant",
                crate::local::CallTranscriptSpeaker::PersonInstruction => "Person guidance",
                crate::local::CallTranscriptSpeaker::Note => "Note",
            };
            Some(format!("- {speaker}: {text}"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    if transcript.is_empty() {
        format!(
            "{base}\n\nRecovery note (automatic retry {attempt}/{max_retries}): Your previous turn \
             stopped responding on a slow network, so the kernel restarted your turn automatically. \
             The call is STILL ACTIVE — do NOT repeat the opening disclosure or re-introduce \
             yourself. Continue right where the call left off with chariox.call.speak."
        )
    } else {
        format!(
            "{base}\n\nRecovery note (automatic retry {attempt}/{max_retries}): Your previous turn \
             stopped responding on a slow network, so the kernel restarted your turn automatically. \
             The call is STILL ACTIVE — do NOT repeat the opening disclosure or re-introduce \
             yourself. Continue right where the call left off with chariox.call.speak.\n\n\
             Transcript so far:\n{transcript}"
        )
    }
}

impl KernelRuntimeState {
    pub fn calls(&self) -> &Arc<crate::calls::CallService> {
        &self.owned.calls
    }

    pub fn caller_is_call_owner(&self, caller: &crate::runtime::command::KernelCaller) -> bool {
        let owner = self.owned.config_projection.local_owner_user_id();
        let identity = caller
            .user_id
            .as_deref()
            .unwrap_or(caller.caller_id.as_str());
        self.owned.kernel_decision_owner_matches(identity, &owner)
    }

    pub async fn call_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        caller: &str,
        command: CallCommand,
    ) -> Result<CallResult, DaemonError> {
        let owner = self.owned.config_projection.local_owner_user_id();
        if !self.owned.kernel_decision_owner_matches(caller, &owner) {
            return Err(call_error(
                "call_not_owner",
                "Only the owner of this phone uses its calls.",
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
        let mut reconcile_after_ok = false;
        let changed = match command {
            CallCommand::Status => {
                return Ok(CallResult::Status {
                    status: Box::new(CallServiceStatus {
                        modem: calls.modem_state(),
                        policy: calls.policy(),
                        policy_warning: calls.policy_warning(),
                        call_agent: self.call_agent_status().await,
                        default_system_prompt: Some(
                            crate::local::CallDefaultSystemPrompt::current(),
                        ),
                        deleted_calls: self.deleted_calls(),
                        texts_locked: self.call_texts_locked(),
                        missed_count: self
                            .owned
                            .durable_state_store
                            .unseen_missed_call_count()
                            .unwrap_or(0),
                        open_calls: calls
                            .open_calls()
                            .into_iter()
                            .map(|call| OpenCall {
                                lines: calls
                                    .conversation(&call.call_id)
                                    .map(|conversation| conversation.live_lines())
                                    .unwrap_or_default(),
                                call,
                            })
                            .collect(),
                    }),
                })
            }
            CallCommand::Place {
                number,
                handler: CallHandlerChoice::Person,
            } => {
                let source = self.dial_source_for_number(&number).await;
                let placed = calls.place_with_source(&number, source, actor).await?;
                self.mark_missed_calls_handled_for_callback(&number);
                placed
            }
            CallCommand::Place {
                number,
                handler: CallHandlerChoice::Agent { instruction },
            } => {
                // An agent never calls an emergency number, whoever asks: the person gets the Call offer.
                let dial = crate::calls::emergency::normalize_dial_number(&number)
                    .map_err(|error| call_error("call_invalid_number", &format!("{error}.")))?;
                if calls.is_emergency_number(&dial) {
                    return Ok(CallResult::EmergencyNumber { number: dial });
                }
                // The person's own Agent calls request is the instruction; only the call agent dials.
                let source = self.dial_source_for_number(&dial).await;
                let context = self.resolve_call_context(Some(&dial)).await;
                let binding = self.person_call_agent_binding(&instruction, context)?;
                match calls
                    .place_for_agent_with_source(&number, source, binding.clone(), actor)
                    .await
                {
                    Ok(PlaceOutcome::Placed(call)) => {
                        self.mark_missed_calls_handled_for_callback(&number);
                        self.submit_call_prompt(&binding, &call, None).await?;
                        *call
                    }
                    Ok(PlaceOutcome::EmergencyNumber(number)) => {
                        return Ok(CallResult::EmergencyNumber { number })
                    }
                    Err(error) => {
                        self.publish_calls(Vec::new()).await;
                        return Err(error);
                    }
                }
            }
            CallCommand::Answer {
                call_id,
                handler: CallHandlerChoice::Person,
            } => {
                reconcile_after_ok = true;
                let answered = if from_the_phone(self.device_services(), command_context) {
                    calls.answer(&call_id, actor).await
                } else {
                    calls.answer_for_remote(&call_id, actor).await
                };
                self.reconcile_on_err(answered).await?
            }
            CallCommand::Answer {
                call_id,
                handler: CallHandlerChoice::Agent { instruction },
            } => {
                reconcile_after_ok = true;
                self.require_call_internet(true).await?;
                if self.call_agent_finishes_call_before()
                    && calls.begin_agent_wait(&call_id).is_some()
                    && !self.wait_for_call_before(&call_id).await
                {
                    return Err(call_error(
                        "call_not_ringing",
                        "This call is no longer ringing.",
                    ));
                }
                let peer = calls.open_call(&call_id).and_then(|call| call.number);
                let context = self.resolve_call_context(peer.as_deref()).await;
                let binding = if instruction.trim().is_empty() {
                    self.call_agent_binding(
                        AGENT_CHIPS[0].1,
                        Some(AGENT_CHIPS[0].2.to_string()),
                        context,
                    )
                    .map_err(|reason| call_error("call_agent_unavailable", &reason))?
                } else {
                    self.person_call_agent_binding(&instruction, context)?
                };
                let answered = calls
                    .answer_by_agent(&call_id, binding.clone(), actor)
                    .await;
                if let Err(DaemonError::RelayTransport { code, message, .. }) = &answered {
                    if code == "call_no_voice_ready" {
                        if let Some(updated) = calls.mark_call_no_voice(&call_id, message) {
                            self.publish_calls(vec![updated]).await;
                        }
                    }
                }
                let (call, _) = self.reconcile_on_err(answered).await?;
                match calls.open_call(&call.call_id) {
                    Some(open)
                        if open.state == CallState::Active
                            && matches!(open.handler, crate::local::CallHandler::Agent { .. }) =>
                    {
                        if let Err(error) = self.submit_call_prompt(&binding, &call, None).await {
                            self.reconcile_calls(ModemSignal::Calls).await;
                            return Err(error);
                        }
                        call
                    }
                    Some(open) => open,
                    None => return Err(call_error("call_not_found", "The call ended.")),
                }
            }
            CallCommand::TakeOver { call_id } => {
                let taken = if from_the_phone(self.device_services(), command_context) {
                    calls.take_over(&call_id, actor).await
                } else {
                    calls.take_over_for_remote(&call_id, actor).await
                };
                self.reconcile_on_err(taken).await?
            }
            CallCommand::HandToAgent {
                call_id,
                instruction,
            } => {
                let handed = self
                    .hand_call_to_agent(&call_id, &instruction, actor, true)
                    .await;
                self.reconcile_on_err(handed).await?.0
            }
            CallCommand::AttachAudio { call_id } => {
                let attached = calls.attach_remote_audio(&call_id).await;
                let (attached, call) = self.reconcile_on_err(attached).await?;
                self.publish_calls(vec![call]).await;
                if calls.needs_reconcile() {
                    self.spawn_reconcile_calls();
                }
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
                let detached = calls
                    .detach_remote_audio(&call_id, &stream_id, hand_to_phone)
                    .await;
                self.reconcile_on_err(detached).await?
            }
            CallCommand::Instruct { call_id, text } => {
                // Stored and shown without publishing: a ringing call's card is already up.
                let call = calls.instruct(&call_id, &text)?;
                let lines = calls.lines(&call_id, 0);
                self.store_call(&call, &lines);
                calls.changes().record_change();
                return Ok(call_reply(call, lines));
            }
            CallCommand::RequestCall {
                number,
                goal,
                requester,
            } => {
                let actor = match &requester {
                    Some(requester) => CallActor::Agent {
                        agent_id: requester.agent_id.clone(),
                    },
                    None => actor,
                };
                let asker = self.call_asker(command_context);
                return self
                    .request_call(&number, &goal, requester, asker, actor)
                    .await;
            }
            CallCommand::SetPolicy { policy } => return self.set_call_policy(policy).await,
            CallCommand::Decline { call_id } => {
                self.reconcile_on_err(calls.decline(&call_id, actor).await)
                    .await?
            }
            CallCommand::Hangup { call_id } => {
                self.reconcile_on_err(calls.hangup(&call_id, actor).await)
                    .await?
            }
            CallCommand::Unsupported => {
                return Err(call_error(
                    "call_unsupported_operation",
                    "This phone does not support that call action.",
                ));
            }
            CallCommand::SendDtmf { call_id, tones } => {
                let call = calls.send_keypad_tones(&call_id, &tones).await?;
                // Key presses never enter the call history or the calls feed.
                return Ok(call_reply(call, calls.lines(&call_id, 0)));
            }
            CallCommand::SetAudioRoute {
                call_id,
                muted,
                speaker,
            } => {
                self.reconcile_on_err(calls.set_audio_route(&call_id, muted, speaker).await)
                    .await?
            }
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
            CallCommand::MarkMissedSeen => {
                self.owned.durable_state_store.mark_missed_calls_seen()?;
                let _ = self.clear_missed_call_notices();
                calls.changes().record_change();
                return Ok(CallResult::Status {
                    status: Box::new(CallServiceStatus {
                        modem: calls.modem_state(),
                        policy: calls.policy(),
                        policy_warning: calls.policy_warning(),
                        call_agent: self.call_agent_status().await,
                        default_system_prompt: Some(
                            crate::local::CallDefaultSystemPrompt::current(),
                        ),
                        deleted_calls: self.deleted_calls(),
                        texts_locked: self.call_texts_locked(),
                        missed_count: 0,
                        open_calls: calls
                            .open_calls()
                            .into_iter()
                            .map(|call| OpenCall {
                                lines: calls.lines(&call.call_id, 0),
                                call,
                            })
                            .collect(),
                    }),
                });
            }
            CallCommand::Delete { call_id } => {
                self.delete_call(&call_id)?;
                return Ok(CallResult::Deleted { call_id });
            }
        };
        let lines = calls.lines(&changed.call_id, 0);
        self.publish_calls(vec![changed.clone()]).await;
        if (reconcile_after_ok && !matches!(changed.state, CallState::Ended { .. }))
            || calls.needs_reconcile()
        {
            // Run after `publish_calls` so an `Ended` discovered on the modem can never be
            // overwritten by the action's own snapshot (row 2094).
            self.spawn_reconcile_calls();
        }
        Ok(call_reply(changed, lines))
    }

    /// Deletes one ended call: its entry, its text and its notices, on every machine that shows them.
    fn delete_call(&self, call_id: &str) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        if self.owned.calls.open_call(call_id).is_some() {
            return Err(call_error(
                "call_still_open",
                "This call is not over yet. Hang up, then delete it.",
            ));
        }
        if store.call(call_id)?.is_none() {
            return if store.call_was_deleted(call_id)? {
                Ok(())
            } else {
                Err(call_error("call_not_found", "There is no such call."))
            };
        }
        store.delete_call(call_id, self.missed_call_notice_ids(call_id))?;
        self.record_person_inbox_change();
        self.owned.calls.changes().record_change();
        Ok(())
    }

    fn deleted_calls(&self) -> u32 {
        self.owned
            .durable_state_store
            .deleted_call_count()
            .unwrap_or(0)
    }

    /// This phone's call agent as the person chose it, its name, and whether it can take a call now; none when no
    /// call agent is chosen. While a call is open, a call that takes away the phone's internet counts too.
    pub async fn call_agent_status(&self) -> Option<crate::local::CallAgentStatus> {
        let choice = self.owned.calls.policy().call_agent?;
        let mut now = self.call_agent_now();
        // A reason of its own that a setting mends, or an agent already on the call, stays the reason.
        let internet_matters = now
            .refusal
            .as_ref()
            .is_none_or(|refusal| refusal.reason == call_agent_warming());
        if internet_matters
            && self.owned.calls.call_open()
            && self.owned.device.mobile_data_cut().await
        {
            let ringing = self
                .owned
                .calls
                .open_calls()
                .iter()
                .all(|call| call.state == CallState::RingingIn);
            now.refusal = Some(no_internet(ringing));
        } else if now.refusal.is_none() {
            if let Some(voice_refusal) = self.call_voice_refusal(None).await {
                now.refusal = Some(voice_refusal);
            }
        }
        Some(crate::local::CallAgentStatus {
            provider: choice.provider,
            model: choice.model,
            account_id: choice.account_id,
            name: now.name,
            state: match now.refusal {
                None => crate::local::CallAgentState::Ready,
                Some(refusal)
                    if [call_agent_on_call(), call_agent_working()]
                        .contains(&refusal.reason.as_ref()) =>
                {
                    crate::local::CallAgentState::Busy
                }
                Some(refusal) => crate::local::CallAgentState::Unavailable {
                    reason: refusal.reason.into(),
                    remedy: refusal.remedy,
                },
            },
        })
    }

    /// Whether at least one voice (local phone voice or live voice) can speak for an agent call (row 2224).
    async fn call_voice_refusal(&self, call_id: Option<&str>) -> Option<Refusal> {
        if self.owned.calls.local_voice_ready() {
            return None;
        }
        if let Some(reason) = call_id.and_then(|id| self.owned.calls.call_no_voice_reason(id)) {
            return Some(Refusal {
                reason: reason.into(),
                remedy: Some(CallAgentRemedy::CallAgent),
            });
        }
        let owner = self.owned.config_projection.local_owner_user_id();
        let live_voice = self.owned.voice.live_voice(&owner);
        self.owned
            .calls
            .check_call_voice_ready(&owner, &live_voice)
            .await
            .err()
            .map(|reason| Refusal {
                reason: reason.into(),
                remedy: Some(CallAgentRemedy::CallAgent),
            })
    }

    /// Whether the call agent can answer the ringing call. An agent that only finishes its turn for the call before
    /// can: the ringing call waits for it.
    async fn ringing_call_offer(&self, call_id: &str) -> CallAgentOffer {
        let waits = self.owned.calls.agent_waits(call_id);
        let must_be_idle = !waits && !self.call_agent_finishes_call_before();
        let refusal = self.call_agent_ready(must_be_idle).refusal;
        let settings_help = refusal
            .as_ref()
            .is_some_and(|refusal| refusal.remedy.is_some());
        if !settings_help && self.owned.device.mobile_data_cut().await {
            return CallAgentOffer::Cannot(no_internet(true).into());
        }
        if let Some(refusal) = refusal {
            return CallAgentOffer::Cannot(refusal.into());
        }
        if let Some(voice_refusal) = self.call_voice_refusal(Some(call_id)).await {
            return CallAgentOffer::Cannot(voice_refusal.into());
        }
        if waits {
            CallAgentOffer::Waits
        } else {
            CallAgentOffer::Can
        }
    }

    /// The call the person talks on goes to the phone's call agent: the button of every client and the agents' tool.
    /// `start_turn` is false when the call agent itself asked and goes on in the turn it has. It then gets with the
    /// call what its own turn would have told it.
    pub async fn hand_call_to_agent(
        &self,
        call_id: &str,
        instruction: &str,
        actor: CallActor,
        start_turn: bool,
    ) -> Result<(CallSnapshot, Option<String>), DaemonError> {
        let calls = &self.owned.calls;
        let peer = calls.open_call(call_id);
        // Never an id a client made up: only an open call is logged.
        let step = |step| {
            if peer.is_some() {
                crate::calls::log_step(call_id, step);
            }
        };
        step("pressed");
        // Before anything changes: the person keeps the microphone when the agent could not speak.
        self.require_call_internet(false).await?;
        step("internet_checked");
        // Looked up when the call came in.
        let context = match calls.known_context(call_id) {
            Some(context) => context,
            None => {
                self.resolve_call_context(peer.as_ref().and_then(|call| call.number.as_deref()))
                    .await
            }
        };
        step("contact_known");
        let binding = self.hand_over_binding(instruction, context, start_turn)?;
        let (call, _) = calls
            .hand_to_agent(call_id, binding.clone(), actor.clone())
            .await?;
        if start_turn {
            if let Err(error) = self.submit_call_prompt(&binding, &call, None).await {
                // An agent that gets no task would leave the caller in silence.
                let back = calls.take_over(call_id, actor).await?;
                self.publish_calls(vec![back]).await;
                return Err(error);
            }
            return Ok((call, None));
        }
        let briefing = self.call_briefing(&binding, &call, None);
        Ok((call, Some(briefing)))
    }

    /// Refuses the call agent for a call that takes away the phone's internet, before anything on the call changes.
    async fn require_call_internet(&self, ringing: bool) -> Result<(), DaemonError> {
        if self.owned.device.mobile_data_cut().await {
            return Err(call_error(
                "call_agent_unavailable",
                &no_internet(ringing).reason,
            ));
        }
        Ok(())
    }

    /// Keeps the open ringing card's offer of the call agent true for as long as it is polled: Wi-Fi may join, or
    /// the agent may get ready, while the call rings. Not each of these is a change of the calls, so it also looks
    /// once a second.
    async fn keep_agent_offer(&self, call_id: &str) -> std::convert::Infallible {
        let changes = self.owned.calls.changes();
        loop {
            let seen = changes.sequence();
            let offer = self.ringing_call_offer(call_id).await;
            self.owned
                .update_call_card(&card_id(call_id), |card| offer_call_agent(card, offer));
            let _ =
                tokio::time::timeout(AGENT_OFFER_LOOK, changes.wait_for_change_after(seen)).await;
        }
    }

    /// Only the private binding identifies the phone's Room. Its name can change, and an
    /// unrelated Room (including one belonging to a previous owner) may have the same name.
    pub fn owner_call_agent_ref(&self) -> Option<crate::calls::CallAgentRef> {
        let owner = self.owned.config_projection.local_owner_user_id();
        self.phone_room_binding(&owner).ok()
    }

    pub fn phone_room_binding(
        &self,
        owner: &str,
    ) -> Result<crate::calls::CallAgentRef, &'static str> {
        let bound = self
            .owned
            .calls
            .call_agent_ref()
            .ok_or_else(call_agent_not_set_up)?;
        let room_owner = self
            .owned
            .session_store
            .session_owner_user_id(&bound.session_id)
            .ok_or_else(call_agent_gone)?;
        if !self.owned.kernel_decision_owner_matches(&room_owner, owner) {
            return Err(call_agent_other_owner());
        }
        Ok(bound)
    }

    fn bound_call_agent(
        &self,
        bound: &crate::calls::CallAgentRef,
    ) -> Option<crate::agent::AgentInstance> {
        self.owned
            .agent_store
            .get_agent(&bound.agent_id)
            .ok()
            .filter(|agent| agent.session_id() == bound.session_id && !agent.archived())
    }

    /// The call agent now: its name, and why it cannot take a call (none: ready, `bound` is the agent).
    fn call_agent_now(&self) -> CallAgentNow {
        self.call_agent_ready(true)
    }

    /// [`Self::call_agent_now`]; the call agent that asks for the call itself is not refused for the turn it asks in
    /// (`must_be_idle` false).
    fn call_agent_ready(&self, must_be_idle: bool) -> CallAgentNow {
        let now = self.bound_and_free_call_agent(must_be_idle);
        if let Some(bound) = &now.bound {
            // An account at its limit is the reason to show, even while the failed run is restarting.
            if let Some((reason, remedy)) = self.call_agent_account_refusal(bound) {
                return CallAgentNow::refused(now.name, reason, Some(remedy));
            }
            let ready = self
                .owned
                .provider_store
                .get_run_for_agent(&bound.session_id, &bound.agent_id)
                .is_some_and(|run| {
                    matches!(
                        run.state(),
                        crate::provider::ProviderRunState::Running
                            | crate::provider::ProviderRunState::Parked
                    ) && self.owned.calls.discovered_call_tools(run.id())
                });
            if !ready {
                let (reason, remedy) = self
                    .owned
                    .calls
                    .start_block()
                    .map_or_else(|| (call_agent_warming(), None), start_block_reason);
                return CallAgentNow::refused(now.name, reason, remedy);
            }
        }
        now
    }

    /// Ready includes a model that can answer (row 1273): the call agent's account must be signed in
    /// and must not be at its usage limit.
    fn call_agent_account_refusal(
        &self,
        bound: &crate::calls::CallAgentRef,
    ) -> Option<(String, CallAgentRemedy)> {
        let agent = self.bound_call_agent(bound)?;
        let profile = agent.provider_account_profile();
        let now = crate::session::unix_epoch_ms();
        let usage = self.owned.usage_limit_profile(&agent, profile);
        if let Some(account) = usage.as_ref().filter(|account| {
            let auth_state = if account.provider == "opencode" {
                if !crate::account_profile::is_opencode_go_model(agent.model()) {
                    return false;
                }
                account
                    .services
                    .iter()
                    .find(|service| service.service_id == "opencode-go")
                    .map_or(
                        crate::account_profile::ProviderAccountAuthState::NotConfigured,
                        |service| service.auth_state,
                    )
            } else {
                account.auth_state
            };
            matches!(
                auth_state,
                crate::account_profile::ProviderAccountAuthState::Expired
                    | crate::account_profile::ProviderAccountAuthState::NotConfigured
            )
        }) {
            return Some((
                card_copy(
                    CALL_CARD_TYPE,
                    "agent_account_sign_in",
                    &[("account", &account.label)],
                ),
                CallAgentRemedy::Accounts,
            ));
        }
        let model = agent.model().unwrap_or("default");
        let capacity_back = |stopped_at_ms: u64| {
            usage.as_ref().is_some_and(|profile| {
                !profile.has_confirmed_exhaustion(model, now)
                    && profile.usage_capacity_observed_after(agent.model(), stopped_at_ms, now)
            })
        };
        let matches_account = |provider: &str, account_profile: &str| {
            agent.matches_usage_limit_profile(provider, account_profile)
                && (account_profile == "default"
                    || usage
                        .as_ref()
                        .is_none_or(|resolved| resolved.profile_id == account_profile))
        };
        let has_meter = usage
            .as_ref()
            .is_some_and(|profile| profile.has_usage_meter(agent.model(), now));
        let call_limit = self.owned.calls.call_agent_usage_limit().filter(|limit| {
            matches_account(&limit.provider, &limit.account_profile)
                && limit.reset_at_ms.map_or(has_meter, |reset| reset > now)
                && !capacity_back(limit.stopped_at_ms)
        });
        let stop = agent.usage_limit_wait().filter(|stop| {
            !stop.reset_reached(now)
                && matches_account(&stop.provider, &stop.account_profile)
                && !self.owned.usage_limit_capacity_is_back(&agent, stop, now)
        });
        let exhausted = call_limit.is_some()
            || stop.is_some()
            || usage
                .as_ref()
                .is_some_and(|usage| usage.has_confirmed_exhaustion(model, now));
        if !exhausted {
            return None;
        }
        // The call limit / stop holds the reset the provider named for this agent's turn; the account's meter may not know it.
        let back = call_limit
            .as_ref()
            .and_then(|limit| limit.reset_at_ms.filter(|&at| at > now))
            .or_else(|| stop.and_then(|stop| stop.resumes_at_ms.filter(|&at| at > now)))
            .or_else(|| usage.and_then(|usage| usage.usage_limit_reset_at_ms(agent.model(), now)))
            .map(|at_ms| {
                super::usage_limit_runtime::clock(at_ms, self.owned.owner_time_zone().as_deref())
            });
        let account = self.owned.account_label(&agent, profile);
        Some((
            match back {
                Some(time) => card_copy(
                    CALL_CARD_TYPE,
                    "agent_account_limit_until",
                    &[("account", &account), ("time", &time)],
                ),
                None => card_copy(
                    CALL_CARD_TYPE,
                    "agent_account_limit",
                    &[("account", &account)],
                ),
            },
            CallAgentRemedy::CallAgent,
        ))
    }

    fn idle_call_agent(&self) -> CallAgentNow {
        self.bound_and_free_call_agent(true)
    }

    fn bound_and_free_call_agent(&self, must_be_idle: bool) -> CallAgentNow {
        const SETTINGS: Option<CallAgentRemedy> = Some(CallAgentRemedy::CallAgent);
        if self.owned.calls.policy().call_agent.is_none() {
            return CallAgentNow::refused(CALL_AGENT_NAME.into(), no_call_agent(), SETTINGS);
        }
        let owner = self.owned.config_projection.local_owner_user_id();
        let bound = match self.phone_room_binding(&owner) {
            Ok(bound) => bound,
            Err(reason) => return CallAgentNow::refused(CALL_AGENT_NAME.into(), reason, SETTINGS),
        };
        let Some(agent) = self.bound_call_agent(&bound) else {
            return CallAgentNow::refused(CALL_AGENT_NAME.into(), call_agent_gone(), SETTINGS);
        };
        let name = agent.alias().unwrap_or(CALL_AGENT_NAME).to_string();
        if self.owned.calls.agent_on_call() {
            CallAgentNow::refused(name, call_agent_on_call(), None)
        } else if must_be_idle && self.call_agent_turn(&bound).is_some() {
            CallAgentNow::refused(name, call_agent_working(), None)
        } else {
            CallAgentNow {
                name,
                bound: Some(bound),
                refusal: None,
            }
        }
    }

    /// The turn the call agent is in now.
    fn call_agent_turn(
        &self,
        bound: &crate::calls::CallAgentRef,
    ) -> Option<crate::session::PromptQueueItem> {
        let session = self
            .owned
            .session_store
            .get_session(&bound.session_id)
            .ok()?;
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &bound.agent_id)
    }

    /// Whether the call agent is only finishing its turn for a call that is over.
    fn call_agent_finishes_call_before(&self) -> bool {
        let calls = &self.owned.calls;
        !calls.agent_on_call()
            && calls
                .call_agent_ref()
                .and_then(|bound| self.call_agent_turn(&bound))
                .is_some_and(|turn| calls.is_call_turn(turn.id()))
    }

    /// Lets the call agent finish its turn for the call before while this one still rings; false when somebody else
    /// took the call meanwhile. The two turns never overlap: the first one's late `chariox.call.hang_up` would end
    /// the new caller's call.
    async fn wait_for_call_before(&self, call_id: &str) -> bool {
        let calls = &self.owned.calls;
        let finished = async {
            // At least one look later: the ringing call is stored and shown before anything answers it.
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                // A turn that starts right behind the call's own one is waited for in the same time.
                let in_a_turn = calls
                    .call_agent_ref()
                    .is_some_and(|bound| self.call_agent_turn(&bound).is_some());
                if calls.agent_on_call() || !in_a_turn || !calls.agent_waits(call_id) {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(CALL_BEFORE_WAIT, finished).await;
        calls.end_agent_wait(call_id)
    }

    /// Looks up the caller's name beside the call, so the contacts never hold back the ringing card. The
    /// name is then on the open call, and on its card while that still waits for the person. Right after a start the
    /// phone's address book may not be loaded: a caller nobody here knows is looked up again until it is.
    fn look_up_caller(&self, call_id: &str) {
        if !self.owned.calls.begin_contact_lookup(call_id) {
            return;
        }
        let state = self.clone();
        let call_id = call_id.to_owned();
        tokio::spawn(async move {
            let calls = &state.owned.calls;
            let context = loop {
                let Some(names) = state.names_now().await else {
                    return calls.retry_contact_lookup(&call_id);
                };
                let Some(call) = calls.open_call(&call_id) else {
                    return;
                };
                let context = crate::calls::CallContext::from_contacts(
                    &names.contacts,
                    &state.modem_own_numbers(),
                    call.number.as_deref(),
                );
                let again = match names.missing {
                    Some(missing) if context.party == crate::calls::CallParty::Unknown => missing,
                    _ => break context,
                };
                tokio::time::sleep(match again {
                    BookMissing::NotLoadedYet => CONTACTS_NOT_LOADED_RETRY,
                    BookMissing::Unreadable => CONTACTS_UNREADABLE_RETRY,
                })
                .await;
            };
            if let Some(name) = context.peer_display_name() {
                calls.record_contact_lookup(&call_id, Some(name));
                state.name_ringing_card(&call_id);
                calls.changes().record_change();
            }
            let owner = state.owner_profile_display_name();
            calls.remember_context(&call_id, context.with_owner_name_fallback(owner.as_deref()));
        });
    }

    /// The person talks on this call: their agent's first words are made ready beside it, so a hand-over needs no wait.
    fn prepare_hand_over(&self, call: &CallSnapshot) {
        if !self.owned.calls.begin_hand_over_preparation(&call.call_id) {
            return;
        }
        let (state, call) = (self.clone(), call.clone());
        tokio::spawn(async move {
            if state.require_call_internet(false).await.is_err() {
                return;
            }
            let context = match state.owned.calls.known_context(&call.call_id) {
                Some(context) => context,
                None => state.resolve_call_context(call.number.as_deref()).await,
            };
            // With and without words of the person for the agent: the two begin differently. A busy agent may be free by then.
            let bindings: Vec<_> = ["", "Help the caller."]
                .into_iter()
                .filter_map(|words| state.hand_over_binding(words, context.clone(), false).ok())
                .collect();
            if !bindings.is_empty() {
                state.owned.calls.prepare_hand_over(bindings);
            }
        });
    }

    /// Puts the open call's contact name on its ringing card; a card that was answered or closed stays gone.
    fn name_ringing_card(&self, call_id: &str) {
        let Some(call) = self.owned.calls.open_call(call_id) else {
            return;
        };
        if call.contact_name.is_some() {
            let card = crate::local::CallCard::new(&call, &self.owned.config_projection.snapshot());
            self.owned
                .rename_call_card(&card_id(call_id), card.title(CALL_CARD_TYPE), card);
        }
    }

    fn modem_own_numbers(&self) -> Vec<String> {
        self.owned.calls.modem_own_numbers()
    }

    fn owner_profile_display_name(&self) -> Option<String> {
        self.owned.owner_profile_display_name()
    }

    /// Whether `raw_number` matches a contact phone saved without a country code (so abroad
    /// dialling qualifies only saved contacts and never rewrites typed/local numbers).
    pub async fn dial_source_for_number(
        &self,
        raw_number: &str,
    ) -> crate::calls::dial_country::DialSource {
        let Ok(normalized) = crate::calls::emergency::normalize_dial_number(raw_number) else {
            return crate::calls::dial_country::DialSource::Direct;
        };
        if !crate::calls::dial_country::needs_abroad_qualification(&normalized) {
            return crate::calls::dial_country::DialSource::Direct;
        }
        let Some(contacts) =
            tokio::time::timeout(CONTACTS_LOOKUP_TIMEOUT, self.contacts_for_names())
                .await
                .ok()
                .flatten()
        else {
            return crate::calls::dial_country::DialSource::Direct;
        };
        if crate::calls::dial_country::has_contact_saved_without_country_code(
            &contacts,
            &normalized,
        ) {
            crate::calls::dial_country::DialSource::SavedContactWithoutCountryCode
        } else {
            crate::calls::dial_country::DialSource::Direct
        }
    }

    /// Resolves owner name, own numbers, matched peer, and bounded contacts summary for a call.
    /// Bounded in time so the contacts' first read never delays ringing or answering.
    pub async fn resolve_call_context(
        &self,
        peer_number: Option<&str>,
    ) -> crate::calls::CallContext {
        let contacts = tokio::time::timeout(CONTACTS_LOOKUP_TIMEOUT, self.contacts_for_names())
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let own_numbers = self.modem_own_numbers();
        let profile_owner_name = self.owner_profile_display_name();
        crate::calls::CallContext::from_contacts(&contacts, &own_numbers, peer_number)
            .with_owner_name_fallback(profile_owner_name.as_deref())
    }

    /// The call agent, bound to a call with this instruction, or why it cannot take one now (a plain sentence).
    fn call_agent_binding(
        &self,
        instruction: &str,
        opening: Option<String>,
        context: crate::calls::CallContext,
    ) -> Result<AgentBinding, Cow<'static, str>> {
        self.binding_of(self.call_agent_now(), instruction, opening, context)
    }

    fn binding_of(
        &self,
        now: CallAgentNow,
        instruction: &str,
        opening: Option<String>,
        context: crate::calls::CallContext,
    ) -> Result<AgentBinding, Cow<'static, str>> {
        match (now.bound, now.refusal) {
            (Some(bound), None) => {
                // The Phone Room is its owner's; a live voice and call recognition use that person's choices and key.
                let owner_id = self
                    .owned
                    .session_store
                    .get_session(&bound.session_id)
                    .map(|session| session.owner_user_id().to_string())
                    .unwrap_or_else(|_| self.kernel_owner_user_id());
                let system_prompt_additions = self
                    .owned
                    .calls
                    .policy()
                    .prompt_additions_for_agent(&bound.agent_id)
                    .map(str::to_owned);
                Ok(AgentBinding {
                    live_voice: self.owned.voice.live_voice(&owner_id),
                    owner_id,
                    session_id: bound.session_id,
                    agent_id: bound.agent_id,
                    instruction: instruction.trim().to_string(),
                    opening,
                    context,
                    system_prompt_additions,
                })
            }
            (_, refusal) => Err(refusal
                .map_or(Cow::Borrowed(call_agent_not_set_up()), |refusal| {
                    refusal.reason
                })),
        }
    }

    /// The call agent for an open call the person hands over, with what they want from it, if they said so.
    fn hand_over_binding(
        &self,
        instruction: &str,
        context: crate::calls::CallContext,
        must_be_idle: bool,
    ) -> Result<AgentBinding, DaemonError> {
        let (instruction, opening) = if instruction.trim().is_empty() {
            (
                "The person was talking on this call and has just let you take over. The caller has heard that they are now talking with you, so do not greet again: ask how you can go on, and help them or take a message.",
                Some("How can I help?".to_string()),
            )
        } else {
            (instruction, None)
        };
        self.binding_of(
            self.call_agent_ready(must_be_idle),
            instruction,
            opening,
            context,
        )
        .map_err(|reason| call_error("call_agent_unavailable", &reason))
    }

    /// The person's own Agent answers / Agent calls request: the phone's call agent with the person's instruction.
    fn person_call_agent_binding(
        &self,
        instruction: &str,
        context: crate::calls::CallContext,
    ) -> Result<AgentBinding, DaemonError> {
        if instruction.trim().is_empty() {
            return Err(call_error(
                "call_invalid_instruction",
                "Say what the agent should do on the call.",
            ));
        }
        self.call_agent_binding(instruction, None, context)
            .map_err(|reason| call_error("call_agent_unavailable", &reason))
    }

    /// `set_policy`: saves the person's call rules. A chosen call agent is checked against this phone's provider
    /// accounts and set up here: the agent the phone set up before is kept (its provider, model and account changed
    /// to the choice) while it is in a Room of the current owner; otherwise a new one is made in the owner's Phone
    /// Room (made when missing).
    async fn set_call_policy(
        &self,
        policy: crate::calls::CallPolicy,
    ) -> Result<CallResult, DaemonError> {
        let policy = policy.validate_and_normalize().map_err(|error| {
            call_error(
                "calls_policy_invalid",
                &format!("These call rules cannot be saved: {error}."),
            )
        })?;
        let bound = match &policy.call_agent {
            None => None,
            Some(choice) => Some(self.set_up_call_agent(choice).await?),
        };
        let calls = &self.owned.calls;
        calls.update_policy_and_call_agent(policy, bound).map_err(|error| {
            crate::logging::warn_with_fields(
                "calls.policy",
                "the call settings could not be saved",
                serde_json::json!({ "error": error.to_string() }),
            );
            call_error("calls_policy_write_failed", "This phone could not save the call settings. Check storage space and try again.")
        })?;
        calls.changes().record_change();
        Ok(CallResult::Status {
            status: Box::new(CallServiceStatus {
                modem: calls.modem_state(),
                policy: calls.policy(),
                policy_warning: calls.policy_warning(),
                call_agent: self.call_agent_status().await,
                default_system_prompt: Some(crate::local::CallDefaultSystemPrompt::current()),
                deleted_calls: self.deleted_calls(),
                texts_locked: self.call_texts_locked(),
                missed_count: self
                    .owned
                    .durable_state_store
                    .unseen_missed_call_count()
                    .unwrap_or(0),
                open_calls: Vec::new(),
            }),
        })
    }

    async fn set_up_call_agent(
        &self,
        choice: &crate::calls::CallAgentChoice,
    ) -> Result<crate::calls::CallAgentRef, DaemonError> {
        let owner = self.owned.config_projection.local_owner_user_id();
        self.check_call_agent_account(&owner, choice)?;
        let agent = if let Ok(bound) = self.phone_room_binding(&owner) {
            if let Some(agent) = self.bound_call_agent(&bound) {
                let account = choice.account_id.as_deref().unwrap_or("default");
                if agent.provider() != choice.provider
                    || agent.model() != Some(choice.model.as_str())
                    || agent.provider_account_profile() != account
                {
                    self.update_agent_profile_as(
                        &bound.session_id,
                        &bound.agent_id,
                        &owner,
                        Some(choice.provider.clone()),
                        Some(account.to_string()),
                        Some(choice.model.clone()),
                        None,
                        None,
                        SettingsContext::person(),
                    )
                    .await
                    .map_err(|error| {
                        call_agent_setup_error_for_choice(
                            choice,
                            &error,
                            "This phone could not update the call agent. Check Phone settings and try again.",
                        )
                    })?;
                    self.owned.calls.clear_call_agent_usage_limit();
                }
                return Ok(bound);
            }
            let mut request =
                crate::agent::CreateAgentRequest::new(&bound.session_id, &choice.provider);
            request.owner_user_id = owner;
            request.alias = Some(CALL_AGENT_NAME.into());
            request.model = Some(choice.model.clone());
            request.account_profile = choice.account_id.clone();
            self.spawn_agent(request).await.map_err(|error| {
                call_agent_setup_error_for_choice(
                    choice,
                    &error,
                    "This phone could not replace the call agent in its Room. Try setting it up again in Phone settings.",
                )
            })?
        } else {
            let folder = new_phone_folder().map_err(|error| call_agent_setup_error(
                &error,
                "This phone could not create the Phone Room folder. Check storage space and folder permissions, then try again.",
            ))?;
            // Let Room creation choose an available name, just as it does for the person.
            let request = crate::session::CreateSessionRequest::new(folder.clone(), folder)
                .with_owner_user_id(owner.clone())
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: choice.provider.clone(),
                    model: Some(choice.model.clone()),
                    account_profile: choice.account_id.clone(),
                    ..crate::session::SessionAgentDefaults::default()
                });
            let room_error = |error: DaemonError| {
                call_agent_setup_error_for_choice(
                    choice,
                    &error,
                    "This phone could not set up a Room for the call agent. Try again in Phone settings.",
                )
            };
            let LocalDaemonResponse::SessionCreated {
                agent: Some(agent), ..
            } = self
                .create_session_response(request)
                .await
                .map_err(room_error)?
            else {
                return Err(room_error(DaemonError::InternalInvariant {
                    operation: "calls.agent",
                    message: "expected a new Phone Room".into(),
                }));
            };
            self.alias_agent(
                agent.session_id(),
                agent.id(),
                &owner,
                Some(CALL_AGENT_NAME.into()),
            )
            .await
            .map_err(room_error)?
        };
        Ok(crate::calls::CallAgentRef {
            session_id: agent.session_id().to_string(),
            agent_id: agent.id().to_string(),
        })
    }

    /// A chosen account must be one of this phone's accounts of that provider.
    fn check_call_agent_account(
        &self,
        owner: &str,
        choice: &crate::calls::CallAgentChoice,
    ) -> Result<(), DaemonError> {
        let Some(account) = choice.account_id.as_deref() else {
            return Ok(());
        };
        if !crate::account_profile::provider_supports_managed_account_profiles(&choice.provider) {
            return Err(call_error("call_agent_account_missing", "This provider cannot use a named account. Choose the default account in Phone settings."));
        }
        let account_owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.owned.config_projection.snapshot(),
            owner,
        );
        match self
            .owned
            .provider_account_profiles
            .find(&account_owner, &choice.provider, account)
        {
            Ok(Some(_)) => Ok(()),
            Err(error) => Err(call_agent_setup_error(
                &error,
                "This phone could not check the account. Open Phone settings and try again.",
            )),
            Ok(None) => Err(call_error(
                "call_agent_account_missing",
                &format!(
                    "This phone has no {} account {account}. Choose one of its accounts in Phone settings.",
                    choice.provider
                ),
            )),
        }
    }

    /// Resolves a plain human display name for the requesting assistant/agent (used only in the call
    /// agent's prompt, never stored as a raw internal `agent-<id>` token in `CallSnapshot.audit.instruction`).
    fn call_requester_label(
        &self,
        requester: Option<&crate::local::CallRequester>,
    ) -> Option<String> {
        let requester = requester?;
        let candidate = if requester.kernel_id.is_none() {
            self.owned
                .session_store
                .get_session(&requester.session_id)
                .ok()
                .and_then(|session| {
                    session
                        .assistant()
                        .map(|assistant| assistant.name.trim())
                        .filter(|name| !name.is_empty() && !looks_like_raw_agent_id(name))
                        .map(str::to_owned)
                        .or_else(|| session.agent_display_name(&requester.agent_id))
                })
        } else {
            None
        };
        Some(plain_requester_label(candidate.as_deref()))
    }

    /// Whether `number` is a built-in, country-prefixed, or SIM-listed emergency number for the watched modem.
    pub fn is_emergency_call_number(&self, number: &str) -> bool {
        self.owned.calls.is_emergency_number(number)
    }

    /// `request_call`: the call agent dials for an agent (or the person) with a goal; the outcome goes back to the
    /// requester when the call ends. Emergency numbers are refused with the person's own Call offer.
    pub async fn request_call(
        &self,
        number: &str,
        goal: &str,
        requester: Option<crate::local::CallRequester>,
        asker: Option<crate::calls::CallAsker>,
        actor: CallActor,
    ) -> Result<CallResult, DaemonError> {
        let number = self.number_to_dial(number).await?;
        let dial = crate::calls::emergency::normalize_dial_number(&number)
            .map_err(|error| call_error("call_invalid_number", &format!("{error}.")))?;
        if self.owned.calls.is_emergency_number(&dial) {
            return Ok(CallResult::EmergencyNumber { number: dial });
        }
        let plain_goal = goal.trim();
        if plain_goal.is_empty() {
            return Err(call_error(
                "call_invalid_instruction",
                "Say what the call is for.",
            ));
        }
        let requested_by = self.call_requester_label(requester.as_ref());
        let source = self.dial_source_for_number(&dial).await;
        let context = self.resolve_call_context(Some(&dial)).await;
        let binding = self
            .call_agent_binding(plain_goal, None, context)
            .map_err(|reason| call_error("call_agent_unavailable", &reason))?;
        let call = match self
            .owned
            .calls
            .place_for_agent_with_source(&dial, source, binding.clone(), actor)
            .await
        {
            Ok(PlaceOutcome::Placed(call)) => *call,
            Ok(PlaceOutcome::EmergencyNumber(number)) => {
                return Ok(CallResult::EmergencyNumber { number })
            }
            Err(error) => {
                self.publish_calls(Vec::new()).await;
                return Err(error);
            }
        };
        if let Some(requester) = requester {
            self.owned.calls.set_requester(&call.call_id, requester);
        }
        if let Some(asker) = asker {
            self.owned.calls.keep_asker(&call.call_id, asker);
        }
        self.submit_call_prompt(&binding, &call, requested_by.as_deref())
            .await?;
        self.publish_calls(vec![call.clone()]).await;
        Ok(CallResult::CallRequested {
            request_id: call.call_id.clone(),
            call: Box::new(call),
        })
    }

    /// Starts the bound agent's turn for the call (its prompt names the call and the rules).
    async fn submit_call_prompt(
        &self,
        binding: &AgentBinding,
        call: &CallSnapshot,
        requested_by: Option<&str>,
    ) -> Result<(), DaemonError> {
        let prompt_text = self.call_briefing(binding, call, requested_by);
        self.submit_call_prompt_text(binding, call, prompt_text)
            .await
    }

    /// What the call agent has to know for the call it is on now.
    fn call_briefing(
        &self,
        binding: &AgentBinding,
        call: &CallSnapshot,
        requested_by: Option<&str>,
    ) -> String {
        let conversation = self.owned.calls.conversation(&call.call_id);
        self.tell_the_person_about_the_voice(&call.call_id);
        call_prompt(
            call,
            binding,
            conversation.is_some_and(|conversation| conversation.is_live()),
            requested_by,
        )
    }

    /// Submits a call-agent turn prompt (initial or automatic recovery retry). The Room keeps only its heading, and a
    /// row that leads to the call in Recents.
    pub async fn submit_call_prompt_text(
        &self,
        binding: &AgentBinding,
        call: &CallSnapshot,
        prompt_text: String,
    ) -> Result<(), DaemonError> {
        let attachment = self
            .owned
            .ensure_agent_trigger_attachment(&binding.session_id)?;
        let prompt = crate::session::PromptQueueItem::new(
            super::call_room::call_turn_id(&self.owned.session_store.reserve_prompt_id()),
            &attachment,
            &binding.agent_id,
            call_heading(call),
            crate::session::PromptStatus::Queued,
        )
        .with_text_for_provider(prompt_text.clone());
        let mut submission = self
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: binding.session_id.clone(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .await?;
        // A prompt that starts at once runs under a new id.
        let (crate::session::PromptSubmissionOutcome::Started { prompt }
        | crate::session::PromptSubmissionOutcome::Queued { prompt }) = &submission.outcome;
        self.owned.calls.set_call_turn(prompt.id());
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
        self.show_call_in_room(&binding.session_id, &binding.agent_id, call);
        if let Some(runtime_dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(runtime_dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(mut remote_dispatch) = submission.remote_dispatch.take() {
            remote_dispatch.prompt = prompt_text;
            self.spawn_remote_prompt_dispatch(remote_dispatch);
        }
        Ok(())
    }

    /// Stores a call's audit row and transcript; a failed write is logged (the call goes on).
    pub fn store_call(&self, call: &CallSnapshot, lines: &[CallTranscriptLine]) {
        if self.owned.durable_state_store.text_public_key().is_none() {
            self.prepare_call_texts_logged();
        }
        if let Err(error) = self.owned.durable_state_store.save_call(call, lines) {
            crate::logging::warn_with_fields(
                "calls.history",
                "a call change was not stored",
                serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
            );
        }
    }

    /// Reconciles the modem synchronously when a call action fails, so a call that ended or was
    /// listed again while `tracked.acting` skipped modem signals is reflected immediately.
    pub async fn reconcile_on_err<T>(
        &self,
        outcome: Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        if outcome.is_err() {
            self.reconcile_calls(ModemSignal::Calls).await;
        }
        outcome
    }

    /// Reads the modem's calls in the background after an action succeeds and its own snapshot has
    /// been published, without blocking the caller's RPC reply (row 2094).
    pub fn spawn_reconcile_calls(&self) {
        let state = self.clone();
        tokio::spawn(async move { state.reconcile_calls(ModemSignal::Calls).await });
    }

    /// Stores each changed call, rings for a new ringing one, closes the card of one that stopped ringing, and
    /// moves the `calls` resource.
    pub async fn publish_calls(&self, changed: Vec<CallSnapshot>) {
        // Calls the kernel ended by itself (an agent's voice that stopped) are stored and shown with the next publish.
        let mut changed = changed;
        changed.extend(self.owned.calls.take_unpublished());
        if changed.is_empty() {
            return;
        }
        self.app_sound_for_calls();
        if !self.owned.calls.open_calls().is_empty() {
            self.owned
                .voice_conversations
                .end_device_screen_conversations("Ended because a phone call started.")
                .await;
        }
        for call in &changed {
            let mut call = call.clone();
            if call.contact_name.is_none() {
                self.look_up_caller(&call.call_id);
            }
            self.prepare_hand_over(&call);
            if matches!(call.state, CallState::Ended { .. }) {
                call.audit.tools_used = self.owned.calls.agent_tools_used(&call.call_id);
                call.audit.voice_timing = self.owned.calls.agent_voice_timing(&call.call_id);
            }
            self.store_call(&call, &self.owned.calls.lines(&call.call_id, 0));
            if matches!(call.state, CallState::Ended { .. }) {
                self.owned.calls.drop_ended_agent_call(&call.call_id).await;
            } else {
                self.watch_call_agent(&call.call_id);
            }
            if call.state == CallState::RingingIn {
                self.ring(&call);
            } else {
                self.close_ringing_card(&call.call_id, Some(call.state));
                if call.direction == crate::local::CallDirection::Incoming
                    && matches!(
                        call.state,
                        CallState::Ended {
                            reason: crate::local::CallEndReason::Missed
                        }
                    )
                {
                    if let Err(error) = self.notify_missed_call(&call).await {
                        crate::logging::warn_with_fields(
                            "calls.inbox",
                            "missed call notification was not raised",
                            serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
                        );
                    }
                }
            }
        }
        self.owned.calls.changes().record_change();
    }

    fn mark_missed_calls_handled_for_callback(&self, number: &str) {
        if let Ok(handled_ids) = self
            .owned
            .durable_state_store
            .mark_missed_calls_handled_for_number(number)
        {
            if !handled_ids.is_empty() {
                let _ = self.clear_missed_call_notices_by_ids(&handled_ids);
            }
        }
    }

    fn close_ringing_card(&self, call_id: &str, state: Option<CallState>) {
        let reason = match state {
            Some(CallState::RingingIn) => return,
            Some(CallState::Active) => "answered_elsewhere",
            Some(CallState::Ended {
                reason: crate::local::CallEndReason::Declined,
            }) => "declined",
            _ => "call_ended",
        };
        let _ = self.owned.settle_card_condition_met(
            ACCESS_INTERACTION_SCOPE,
            &card_id(call_id),
            reason.into(),
        );
    }

    /// The phone's own page has drawn the ringing screen with its buttons, `ago_ms` before now: the ring sound may
    /// start, and one log line for each call that still rings, to compare with that start. The page says when it drew, not that the
    /// display was lit.
    pub fn call_screen_drawn(&self, card: &str, ago_ms: u64) {
        let drawn_at_ms = crate::session::unix_epoch_ms().saturating_sub(ago_ms);
        let Some((call, modem_call_id)) = card
            .strip_prefix(RINGING_CARD_PREFIX)
            .and_then(|call_id| self.owned.calls.take_screen_drawn(call_id))
        else {
            return;
        };
        crate::calls::ring_program::tell_screen_drawn(&modem_call_id);
        crate::logging::info_with_fields(
            "calls.card",
            "incoming_call drawn",
            serde_json::json!({
                "call_id": call.call_id, "card_id": card, "drawn_at_ms": drawn_at_ms,
                "after_call_ms": drawn_at_ms.saturating_sub(call.started_at_ms),
            }),
        );
    }

    /// The ringing card: Answer or Decline, from any client of the owner. The first answer wins; the card closes
    /// on every client when the call stops ringing.
    fn ring(&self, call: &CallSnapshot) {
        // The agent was to take it and the phone's microphone stayed on: the card says so.
        let microphone_on = call.agent_unavailable.as_deref()
            == Some(registered_words(CALL_CARD_TYPE, MICROPHONE_ON_WORDS));
        self.ring_after(call, microphone_on.then_some(MICROPHONE_ON_WORDS));
    }

    /// `failed` names the card text for the choice that did not go through, when the card comes up again after one.
    fn ring_after(&self, call: &CallSnapshot, failed: Option<&'static str>) {
        let Some((modem_id, modem_call_id)) = self.owned.calls.modem_identity(&call.call_id) else {
            return;
        };
        let copy = |key: &str, values: &[(&str, &str)]| card_copy(CALL_CARD_TYPE, key, values);
        let config = self.owned.config_projection.snapshot();
        let card = crate::local::CallCard::new(call, &config);
        let agent_waits = self.owned.calls.agent_waits(&call.call_id);
        let message = match failed {
            Some(failed) => failed,
            None if agent_waits => "agent_finishes_call",
            None => "message",
        };
        let interaction = RuntimeInteraction::for_kernel_operation(
            card_id(&call.call_id),
            format!(
                "{CALL_OPERATION_PREFIX}{}:{modem_id}:{modem_call_id}",
                config.daemon_id
            ),
            card.title(CALL_CARD_TYPE),
            copy(message, &[]),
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
            ],
        )
        .with_call(card)
        .with_timeout_sec(RING_CARD_SECONDS);
        let state = self.clone();
        let call_id = call.call_id.clone();
        let owner = self.owned.config_projection.local_owner_user_id();
        // From here on the call is known, so who asks for the ringing calls waits for this card.
        let raising = self.owned.calls.raise_card();
        tokio::spawn(async move {
            // An agent that cannot take the call is not offered; the card says why.
            let interaction =
                offer_call_agent(interaction, state.ringing_call_offer(&call_id).await);
            let mut answer = match state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named(CALL_CARD_TYPE),
                    ACCESS_INTERACTION_SCOPE,
                    &owner,
                    interaction,
                )
                .await
            {
                Ok(answer) => answer,
                Err(_) => {
                    crate::logging::warn_with_fields(
                        "calls.card",
                        "the ringing card could not open",
                        serde_json::json!({ "call_id": call_id, "card_id": card_id(&call_id) }),
                    );
                    return;
                }
            };
            // The call may have stopped ringing while the card opened.
            state.close_ringing_card(
                &call_id,
                state.owned.calls.open_call(&call_id).map(|call| call.state),
            );
            // The name may have come while the card opened.
            state.name_ringing_card(&call_id);
            drop(raising);
            let resolution = tokio::select! {
                biased;
                resolution = &mut answer => resolution,
                never = state.keep_agent_offer(&call_id) => match never {},
            };
            let Ok(resolution) = resolution else {
                return log_card_closed(&call_id, "withdrawn");
            };
            let actor = CallActor::Person {
                client: RINGING_CARD_CLIENT.into(),
            };
            let calls = &state.owned.calls;
            let choice_name = resolution.explicit_choice().map(str::to_owned);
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
                    if let Some(ringing) = state.answer_after_call_before(
                        &call_id,
                        resolution.reply.as_deref(),
                        actor.clone(),
                    ) {
                        log_card_closed(&call_id, "agent_waits");
                        return state.publish_calls(vec![ringing]).await;
                    }
                    state
                        .agent_answers_incoming(&call_id, resolution.reply.as_deref(), actor)
                        .await
                }
                Some("condition_met") => {
                    // Only these kernel-written reasons are safe to log. Never echo a person's reply.
                    let reason = match resolution.reply.as_deref() {
                        Some("answered_elsewhere") => "answered_elsewhere",
                        Some("declined") => "declined",
                        Some("agent_unavailable") => "agent_unavailable",
                        _ => "call_ended",
                    };
                    return log_card_closed(&call_id, reason);
                }
                _ if resolution.is_timed_out() => return log_card_closed(&call_id, "timed_out"),
                _ => return log_card_closed(&call_id, "withdrawn"),
            };
            match changed {
                Ok(call) => {
                    let reason = match call.state {
                        CallState::RingingIn => "agent_unavailable",
                        CallState::Ended { .. } => "declined",
                        _ => "answered",
                    };
                    log_card_closed(&call_id, reason);
                    let ended = matches!(call.state, CallState::Ended { .. });
                    state.publish_calls(vec![call]).await;
                    // Modem signals skipped this call while the action ran; look at the modem
                    // again whenever the call stayed open (or another call was skipped/held back)
                    // so a hang-up from that window is never missed (row 2094).
                    if !ended || state.owned.calls.needs_reconcile() {
                        state.reconcile_calls(ModemSignal::Calls).await;
                    }
                }
                Err(error) => {
                    if matches!(&error, DaemonError::RelayTransport { code, .. }
                        if code == crate::calls::answering::PERSON_TOOK_OVER)
                    {
                        log_card_closed(&call_id, "answered");
                        return;
                    }
                    let declined_first = matches!(&error, DaemonError::RelayTransport { code, .. }
                        if code == crate::calls::answering::DECLINED_FIRST);
                    crate::logging::warn_with_fields(
                        "calls.card",
                        "incoming_call action failed",
                        serde_json::json!({
                            "call_id": call_id,
                            "card_id": card_id(&call_id),
                            "choice": choice_name,
                            "error": error.to_string(),
                        }),
                    );
                    log_card_closed(&call_id, "action_failed");
                    // The caller may have hung up during the action, when the call was left alone: a call that is
                    // over gets no card again.
                    state.reconcile_calls(ModemSignal::Calls).await;
                    if let Some(still_ringing) = state.owned.calls.open_call(&call_id) {
                        if still_ringing.state == CallState::RingingIn {
                            let failed = match choice_name.as_deref() {
                                // The decline is on its way to the modem; nothing went wrong.
                                _ if declined_first => "message",
                                Some("decline") => "decline_failed",
                                Some("answer") => "answer_failed",
                                _ => "action_failed",
                            };
                            state.ring_after(&still_ringing, Some(failed));
                            state.owned.calls.changes().record_change();
                        }
                    }
                }
            }
        });
    }

    /// The ringing card and automatic screening use the same assigned agent.
    /// If it is unavailable the person can still answer or decline the ringing call.
    async fn agent_answers_incoming(
        &self,
        call_id: &str,
        reply: Option<&str>,
        actor: CallActor,
    ) -> Result<CallSnapshot, DaemonError> {
        let unavailable = |reason: &str| {
            let calls = &self.owned.calls;
            let turn = calls
                .call_agent_ref()
                .and_then(|bound| self.call_agent_turn(&bound));
            crate::logging::warn_with_fields(
                "calls.card",
                "the assigned agent could not take the incoming call",
                serde_json::json!({
                    "call_id": call_id,
                    "card_id": card_id(call_id),
                    // The other reasons can name an account.
                    "reason": if reason == call_agent_on_call() {
                        "on_call"
                    } else if reason == call_agent_working() {
                        "working"
                    } else {
                        "not_ready"
                    },
                    "turn_for_ms": turn.as_ref().map(|turn| {
                        crate::session::unix_epoch_ms().saturating_sub(turn.created_at_ms())
                    }),
                    "turn_is_for_a_call": turn.is_some_and(|turn| calls.is_call_turn(turn.id())),
                }),
            );
            calls
                .mark_agent_unavailable(call_id, reason)
                .ok_or_else(|| call_error("call_not_ringing", "This call is no longer ringing."))
        };
        if self.owned.device.mobile_data_cut().await {
            return unavailable(&no_internet(true).reason);
        }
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
        let peer = self
            .owned
            .calls
            .open_call(call_id)
            .and_then(|call| call.number);
        let context = self.resolve_call_context(peer.as_deref()).await;
        let binding = match self.call_agent_binding(&instruction, opening, context) {
            Ok(binding) => binding,
            Err(reason) => return unavailable(&reason),
        };
        match self
            .owned
            .calls
            .answer_by_agent(call_id, binding.clone(), actor.clone())
            .await
        {
            Ok((call, _)) => match self.owned.calls.open_call(&call.call_id) {
                Some(open)
                    if open.state == CallState::Active
                        && matches!(open.handler, crate::local::CallHandler::Agent { .. }) =>
                {
                    if let Err(error) = self.submit_call_prompt(&binding, &call, None).await {
                        // The modem has answered. Do not leave an open line with no recipient.
                        crate::logging::warn_with_fields(
                            "calls.watcher",
                            "the assigned agent could not start its turn",
                            serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                        );
                        return self.owned.calls.hangup(call_id, actor).await;
                    }
                    Ok(call)
                }
                Some(open) => Ok(open),
                None => Err(call_error("call_not_found", "The call ended.")),
            },
            Err(DaemonError::RelayTransport { code, .. }) if code == "call_agent_busy" => {
                unavailable(call_agent_on_call())
            }
            Err(DaemonError::RelayTransport { code, .. })
                if code == crate::calls::MICROPHONE_STAYED_ON =>
            {
                unavailable(registered_words(CALL_CARD_TYPE, MICROPHONE_ON_WORDS))
            }
            Err(DaemonError::RelayTransport { code, message, .. })
                if code == "call_no_voice_ready" =>
            {
                self.owned
                    .calls
                    .mark_call_no_voice(call_id, &message)
                    .ok_or_else(|| {
                        call_error("call_not_ringing", "This call is no longer ringing.")
                    })
            }
            Err(error) => Err(error),
        }
    }

    /// While the call agent finishes the call before, this call rings on with its card, and the person can still take
    /// or decline it. Gives the call to publish, or none when the agent need not wait.
    fn answer_after_call_before(
        &self,
        call_id: &str,
        reply: Option<&str>,
        actor: CallActor,
    ) -> Option<CallSnapshot> {
        if !self.call_agent_finishes_call_before() {
            return None;
        }
        let ringing = self.owned.calls.begin_agent_wait(call_id)?;
        let (state, call_id, reply) = (self.clone(), call_id.to_owned(), reply.map(str::to_owned));
        tokio::spawn(async move {
            if !state.wait_for_call_before(&call_id).await {
                return;
            }
            let close_card = || {
                let _ = state.owned.settle_card_condition_met(
                    ACCESS_INTERACTION_SCOPE,
                    &card_id(&call_id),
                    "agent_unavailable".into(),
                );
            };
            match state
                .agent_answers_incoming(&call_id, reply.as_deref(), actor)
                .await
            {
                Ok(call) => {
                    if call.state == CallState::RingingIn {
                        // The card comes again with all its choices.
                        close_card();
                    }
                    let ended = matches!(call.state, CallState::Ended { .. });
                    state.publish_calls(vec![call]).await;
                    if !ended || state.owned.calls.needs_reconcile() {
                        state.reconcile_calls(ModemSignal::Calls).await;
                    }
                }
                // The person or the caller was faster.
                Err(DaemonError::RelayTransport { code, .. })
                    if matches!(
                        code.as_str(),
                        "call_busy" | "call_not_ringing" | "call_not_found"
                    ) || code == crate::calls::answering::PERSON_TOOK_OVER => {}
                Err(error) => {
                    // The decline is on its way to the modem; nothing went wrong.
                    let failed = if matches!(&error, DaemonError::RelayTransport { code, .. }
                        if code == crate::calls::answering::DECLINED_FIRST)
                    {
                        "message"
                    } else {
                        "action_failed"
                    };
                    crate::logging::warn_with_fields(
                        "calls.card",
                        "the assigned agent could not answer after its call before",
                        serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                    );
                    close_card();
                    state.reconcile_calls(ModemSignal::Calls).await;
                    if let Some(call) = state
                        .owned
                        .calls
                        .open_call(&call_id)
                        .filter(|call| call.state == CallState::RingingIn)
                    {
                        state.ring_after(&call, Some(failed));
                        state.owned.calls.changes().record_change();
                    }
                }
            }
        });
        Some(ringing)
    }

    /// Brings the calls in line with ModemManager after one of its signals.
    pub async fn reconcile_calls(&self, signal: ModemSignal) {
        // While no voice modem is watched (ModemManager or the SIM was not ready at start), every signal looks again:
        // the first call after the SIM unlock is not missed.
        if signal == ModemSignal::Modems
            || self.owned.calls.modem_state() == crate::local::CallModemState::NoModem
        {
            self.owned.calls.watch_modem().await;
            self.owned.calls.changes().record_change();
            if signal == ModemSignal::Modems {
                self.vault_opened_for_call_texts();
            }
        }
        let calls = &self.owned.calls;
        match calls.reconcile_for_watcher(minute_of_day_now()).await {
            Ok((mut changed, approved)) => {
                let mut failed = Vec::new();
                let mut answered_here = false;
                for ringing in approved {
                    let id = &ringing.call_id;
                    // Not in this loop: it also has to see the caller give up.
                    if let Some(ringing) =
                        self.answer_after_call_before(id, None, CallActor::Policy)
                    {
                        changed.push(ringing);
                        continue;
                    }
                    match self
                        .agent_answers_incoming(id, None, CallActor::Policy)
                        .await
                    {
                        Ok(answered) => {
                            answered_here = true;
                            changed.push(answered);
                        }
                        Err(DaemonError::RelayTransport { code, .. })
                            if code == crate::calls::answering::PERSON_TOOK_OVER
                                || code == crate::calls::answering::DECLINED_FIRST => {}
                        Err(error) => {
                            crate::logging::warn_with_fields(
                                "calls.watcher",
                                "the assigned agent could not answer automatically",
                                serde_json::json!({ "call_id": id, "error": error.to_string() }),
                            );
                            failed.push(id.clone());
                        }
                    }
                }
                if answered_here || !failed.is_empty() || calls.needs_reconcile() {
                    // The modem may have listed the call again, or another caller rang, while the agent's answer ran.
                    if let Ok(mut again) = calls.reconcile(minute_of_day_now()).await {
                        changed.append(&mut again);
                    }
                    // Another client may already have answered or declined.
                    changed.extend(failed.iter().filter_map(|id| calls.open_call(id)));
                }
                self.publish_calls(changed).await;
                // Only now that the ended calls are stored, and after the ringing card is up.
                calls.delete_ended_modem_calls().await;
            }
            Err(error) => crate::logging::warn_with_fields(
                "calls.watcher",
                "Phone calls could not be read on this machine",
                serde_json::json!({ "error": error.to_string() }),
            ),
        }
    }

    /// Looks for the voice modem again when a search got no answer: a modem service that is busy
    /// starting may send no further signal. A machine whose service is away stops being asked.
    pub async fn repeat_failed_modem_searches(&self) {
        let mut searches = self.owned.calls.modem_searches();
        let mut pauses = MODEM_SEARCH_PAUSES.iter();
        loop {
            let failed = *searches.borrow_and_update();
            let pause = if failed { pauses.next() } else { None };
            tokio::select! {
                changed = searches.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    // A signal looked by itself.
                    pauses = MODEM_SEARCH_PAUSES.iter();
                }
                () = async {
                    match pause {
                        Some(pause) => tokio::time::sleep(*pause).await,
                        None => std::future::pending().await,
                    }
                } => self.reconcile_calls(ModemSignal::Modems).await,
            }
        }
    }

    /// Follows ModemManager for the kernel's lifetime, on machines that have it.
    /// Device detection: a device pack that declares telephony says this machine has calls. Without any pack the
    /// old rule stands: ModemManager's tools being installed.
    pub async fn run_call_watcher(&self) {
        match self.owned.calls.telephony().clone() {
            crate::calls::CallTelephony::None => {}
            crate::calls::CallTelephony::ModemManager { guess } => {
                if !(installed("mmcli") && installed("gdbus")) {
                    crate::logging::info_with_fields(
                        "calls.watcher",
                        if guess {
                            "Phone calls are unavailable on this machine"
                        } else {
                            "the device pack declares telephony through ModemManager, but its tools are missing"
                        },
                        serde_json::json!({}),
                    );
                    return;
                }
                let state_change_calls = self.owned.calls.clone();
                let qmi_calls = self.owned.calls.clone();
                let modem_ready = self.owned.calls.modem_ready();
                tokio::select! {
                    () = follow_modem_manager(
                        "gdbus",
                        |signal| self.reconcile_calls(signal),
                        move |change| state_change_calls.record_modem_state_changed(change),
                    ) => {},
                    () = async move {
                        crate::calls::qmi_voice::follow_qmi_voice_with_rearm(
                            modem_ready,
                            move || {
                                let calls = qmi_calls.clone();
                                crate::calls::qmi_voice::follow_qmi_voice_end_reasons(
                                    move |record| {
                                        calls.record_qmi_call_end_reason(record);
                                    },
                                )
                            },
                        )
                        .await;
                        std::future::pending::<()>().await;
                    } => {},
                    () = self.repeat_failed_modem_searches() => {},
                    () = self.keep_call_agent_ready() => {},
                    () = self.publish_kernel_ended_calls() => {},
                }
            }
            #[cfg(unix)]
            crate::calls::CallTelephony::Pack(client) => {
                tokio::select! {
                    () = crate::calls::watcher::follow_pack_telephony(
                        client,
                        |signal| self.reconcile_calls(signal),
                    ) => {},
                    () = self.repeat_failed_modem_searches() => {},
                    () = self.keep_call_agent_ready() => {},
                    () = self.publish_kernel_ended_calls() => {},
                }
            }
        }
    }

    /// Stores a call the kernel ended by itself and closes its card at once, without waiting for a signal of the modem.
    pub async fn publish_kernel_ended_calls(&self) {
        let calls = &self.owned.calls;
        loop {
            let seen = calls.changes().sequence();
            if calls.has_unpublished() {
                self.publish_calls(Vec::new()).await;
            } else {
                calls.changes().wait_for_change_after(seen).await;
            }
        }
    }

    // Launch outside the modem loop: an incoming call must ring even during provider startup.
    async fn keep_call_agent_ready(&self) {
        let calls = &self.owned.calls;
        let mut previous = None;
        let mut old_calls_cleaned = false;
        loop {
            let seen = calls.changes().sequence();
            if !matches!(
                calls.modem_state(),
                crate::local::CallModemState::Watching { .. }
            ) || calls.call_agent_ref().is_none()
            {
                calls.changes().wait_for_change_after(seen).await;
                continue;
            }
            if !std::mem::replace(&mut old_calls_cleaned, true) {
                self.take_out_old_call_words().await;
            }
            match self.warm_call_agent(previous.as_deref()).await {
                Ok(run) => previous = run,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "calls.agent",
                        "Could not warm the call agent. Will retry.",
                        serde_json::json!({"error":error.to_string()}),
                    );
                    previous = None;
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    }

    /// Records why the call agent could not start, for the status, and hands the error back.
    fn blocked_start(
        &self,
        chosen: &Option<crate::calls::CallAgentChoice>,
        error: DaemonError,
    ) -> DaemonError {
        use crate::calls::CallAgentStartBlock as Block;
        use crate::error::ProviderProfileRefusal as Refusal;
        let block = match &error {
            DaemonError::ProviderProfileRefused { reason, .. } => match reason {
                Refusal::Unavailable => Block::AccountGone,
                Refusal::Unverified => Block::AccountUnverified,
                Refusal::Unauthenticated => Block::SignInExpired,
                Refusal::UsageExhausted => Block::UsageExhausted,
            },
            DaemonError::VaultUnlock { .. } => Block::VaultLocked,
            error if crate::secret::is_chariox_vault_locked_error(error) => Block::VaultLocked,
            _ if self.call_agent_account_removed() => Block::AccountGone,
            _ => Block::Failed,
        };
        self.record_start_block(chosen, block);
        error
    }

    /// A warm that was in flight when the person chose another call agent must not leave a cause
    /// for the old choice.
    pub fn record_start_block(
        &self,
        chosen: &Option<crate::calls::CallAgentChoice>,
        block: crate::calls::CallAgentStartBlock,
    ) {
        let same_choice = match (
            self.owned.calls.policy().call_agent.as_ref(),
            chosen.as_ref(),
        ) {
            (Some(current), Some(target)) => current.same_runtime_target(target),
            (None, None) => true,
            _ => false,
        };
        if same_choice {
            self.owned.calls.set_start_block(Some(block));
        }
    }

    /// Whether the chosen named account is no longer one of this phone's accounts.
    fn call_agent_account_removed(&self) -> bool {
        let Some(choice) = self.owned.calls.policy().call_agent else {
            return false;
        };
        let Some(account) = choice.account_id.as_deref() else {
            return false;
        };
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.owned.config_projection.snapshot(),
            &self.owned.config_projection.local_owner_user_id(),
        );
        matches!(
            self.owned
                .provider_account_profiles
                .find(&owner, &choice.provider, account),
            Ok(None)
        )
    }

    pub async fn warm_call_agent(
        &self,
        previous: Option<&str>,
    ) -> Result<Option<String>, DaemonError> {
        let Some(bound) = self.idle_call_agent().bound else {
            return Ok(None);
        };
        let chosen = self.owned.calls.policy().call_agent;
        let room = &bound.session_id;
        let agent = &bound.agent_id;
        if let Some(run) = self.owned.provider_store.get_run_for_agent(room, agent) {
            if self.owned.calls.discovered_call_tools(run.id()) {
                return Ok(None);
            }
            // Give the new process a full interval to connect before replacing an idle stale catalog.
            if previous == Some(run.id())
                && run.state() != crate::provider::ProviderRunState::Starting
            {
                self.record_start_block(
                    &chosen,
                    crate::calls::CallAgentStartBlock::NoPhoneControls,
                );
                self.reload_agent_provider_if_idle_for_reason(
                    room,
                    agent,
                    &super::provider_reload::ProviderReloadReason::RuntimeToolCatalog,
                )
                .await
                .map_err(|error| self.blocked_start(&chosen, error))?;
                return Ok(None);
            }
            // A run that is still starting has not failed: an earlier cause no longer applies.
            if run.state() == crate::provider::ProviderRunState::Starting {
                self.owned.calls.set_start_block(None);
            }
            return Ok(Some(run.id().to_owned()));
        }
        // Prompt only if this launch actually needs a locked secret. Wait outside the
        // app lock and keep a one-use unlock alive through the retried launch.
        let launch = || self.agent_utility_provider_run(room, agent, "warm call agent");
        let (_, run) = match launch().await {
            Err(error) if crate::secret::is_chariox_vault_locked_error(&error) => {
                self.record_start_block(&chosen, crate::calls::CallAgentStartBlock::VaultLocked);
                let _unlock = self
                    .ensure_vault_unlocked_for_agent(room, agent, "warm call agent")
                    .await
                    .map_err(|error| self.blocked_start(&chosen, error))?;
                // Unlocked: the launch that follows is progress, not a locked Vault.
                self.owned.calls.set_start_block(None);
                if self.idle_call_agent().bound.as_ref() != Some(&bound) {
                    return Ok(None);
                }
                launch()
                    .await
                    .map_err(|error| self.blocked_start(&chosen, error))?
            }
            result => result.map_err(|error| self.blocked_start(&chosen, error))?,
        };
        self.owned.calls.set_start_block(None);
        Ok(Some(run.id().to_owned()))
    }
}

#[cfg(test)]
mod card_copy_tests {
    use super::*;

    /// Row 1334: on Miguel's call the agent wrote a note before two of its replies, each 0.6 s of silence.
    #[test]
    fn row_1334_the_phone_voice_agent_replies_before_it_writes_notes() {
        let reply = PHONE_VOICE_ROLE
            .find("Reply to the caller first")
            .expect("the brief puts the reply first");
        let note = PHONE_VOICE_ROLE
            .find("chariox.call.note")
            .expect("notes stay available");
        assert!(reply < note, "{PHONE_VOICE_ROLE}");
    }

    /// Row 2269: on a test call the live voice said goodbye, the agent only listened on, and the
    /// caller was left on an open line.
    #[test]
    fn row_2269_the_supervising_agent_knows_that_only_it_can_end_the_call() {
        assert!(LIVE_VOICE_ROLE.contains("Only you can end the call, the voice cannot"));
        assert!(LIVE_VOICE_ROLE.contains("do not listen again, hang up at once"));
    }

    /// Row 1371: the call agent brief must instruct taking messages/appointment requests and
    /// delivering them via chariox.notify_person without agreeing to anything.
    #[test]
    fn row_1371_call_prompt_instructs_taking_requests_and_notifying_person() {
        let call = CallSnapshot {
            call_id: "call-1371".into(),
            direction: crate::local::CallDirection::Outgoing,
            number: Some("+358401234567".into()),
            contact_name: None,
            state: CallState::Active,
            handler: crate::local::CallHandler::None,
            audio: crate::local::CallAudioRoute::default(),
            audio_owner: None,
            started_at_ms: 0,
            answered_at_ms: Some(1),
            ended_at_ms: None,
            audit: crate::local::CallAudit {
                handler_chosen_by: None,
                ended_by: None,
                instruction: None,
                voice_mode: crate::local::CallVoiceMode::Duplex,
                voice_services: Vec::new(),
                disclosure_played: true,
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
        };
        let binding = AgentBinding {
            owner_id: "owner-1".into(),
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            instruction: "Talk to the caller.".into(),
            opening: None,
            live_voice: crate::voice_capabilities::LiveVoiceSettings::default(),
            context: crate::calls::CallContext::default(),
            system_prompt_additions: None,
        };
        let prompt = call_prompt(&call, &binding, true, None);
        assert!(
            prompt.contains("chariox.notify_person"),
            "call prompt must wire notify_person for message/request delivery: {prompt}"
        );
        assert!(
            prompt.to_ascii_lowercase().contains("appointment"),
            "call prompt must explicitly allow taking appointment requests without agreeing: {prompt}"
        );
    }

    #[test]
    fn l22_section_1a_requester_label_uses_plain_name_and_hides_raw_agent_ids() {
        assert_eq!(plain_requester_label(Some("Ops Lead")), "Ops Lead");
        assert_eq!(plain_requester_label(Some("  Assistant  ")), "Assistant");
        assert_eq!(
            plain_requester_label(Some("agent-795369cf1a41f30bb546c64d8a7e90e9")),
            "another assistant"
        );
        assert_eq!(plain_requester_label(Some("agent-2")), "another assistant");
        assert_eq!(plain_requester_label(Some("   ")), "another assistant");
        assert_eq!(plain_requester_label(None), "another assistant");
        assert!(
            !PHONE_VOICE_ROLE.to_ascii_lowercase().contains("kernel"),
            "PHONE_VOICE_ROLE must not expose internal kernel wording: {PHONE_VOICE_ROLE}"
        );
    }

    #[test]
    fn l22_section_1a_call_prompt_formats_plain_requester_separately_from_stored_goal() {
        let call = CallSnapshot {
            call_id: "call-1a".into(),
            direction: crate::local::CallDirection::Outgoing,
            number: Some("+358401234567".into()),
            contact_name: None,
            state: CallState::Dialing,
            handler: crate::local::CallHandler::None,
            audio: crate::local::CallAudioRoute::default(),
            audio_owner: None,
            started_at_ms: 0,
            answered_at_ms: None,
            ended_at_ms: None,
            audit: crate::local::CallAudit {
                handler_chosen_by: None,
                ended_by: None,
                instruction: Some("Ask for the opening hours.".into()),
                voice_mode: crate::local::CallVoiceMode::Duplex,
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
        };
        let binding = AgentBinding {
            owner_id: "owner-1".into(),
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            instruction: "Ask for the opening hours.".into(),
            opening: None,
            live_voice: crate::voice_capabilities::LiveVoiceSettings::default(),
            context: crate::calls::CallContext::default(),
            system_prompt_additions: None,
        };
        let with_requester = call_prompt(&call, &binding, true, Some("Ops Lead"));
        assert!(
            with_requester.contains("Requested by Ops Lead: Ask for the opening hours."),
            "{with_requester}"
        );
        assert!(
            !with_requester.contains("asks you to call"),
            "{with_requester}"
        );
        assert!(!with_requester.contains("agent-1"), "{with_requester}");
        assert!(
            !with_requester
                .replace("call-agent-default-v1", "")
                .contains("agent-"),
            "{with_requester}"
        );
        let direct = call_prompt(&call, &binding, false, None);
        assert!(direct.contains("Ask for the opening hours."), "{direct}");
        assert!(!direct.contains("Requested by"), "{direct}");
        assert!(!direct.to_ascii_lowercase().contains("kernel"), "{direct}");
    }

    #[test]
    fn every_start_block_has_registered_words() {
        use crate::calls::CallAgentStartBlock as Block;
        for block in [
            Block::VaultLocked,
            Block::AccountGone,
            Block::AccountUnverified,
            Block::SignInExpired,
            Block::UsageExhausted,
            Block::NoPhoneControls,
            Block::Failed,
        ] {
            assert!(!start_block_reason(block).0.is_empty());
        }
        assert!(call_agent_warming().contains("getting ready"));
    }

    #[test]
    fn every_call_card_word_comes_from_the_registry() {
        for key in [
            "title",
            "message",
            "unknown_caller",
            "answer",
            "decline",
            "agent_answers",
            "instruction_label",
            "instruction_placeholder",
            "decline_failed",
            "answer_failed",
            "agent_microphone_on",
            "action_failed",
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
            card_copy(CALL_CARD_TYPE, "title", &[("caller", "+4930")]),
            "+4930"
        );
        assert_eq!(card_copy(CALL_CARD_TYPE, "message", &[]), "Incoming call");
    }

    #[test]
    fn from_the_phone_recognizes_persisted_device_screen_thumbprint_over_relay() {
        let dir = crate::test_support::TestTempDir::new("calls-from-the-phone-thumbprint");
        let device = crate::device::DeviceServices::new(
            crate::device::DeviceEnvironment::without_buses(dir.path()),
        );
        let calls = crate::calls::CallService::with_test_modem(dir.path().to_path_buf());
        let phone_thumbprint = "phone-kiosk-thumbprint-01";
        device.record_device_screen_thumbprint(phone_thumbprint);

        let relay_cmd = |thumbprint: &str, class: Option<crate::local::KernelConnectionClass>| {
            let mut caller = crate::runtime::command::KernelCaller::for_source(
                &crate::runtime::command::KernelCommandSource::RelayClient,
            );
            caller.connection_class = class;
            caller.public_key_thumbprint = Some(thumbprint.to_string());
            let mut cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
                "calls-takeover-origin",
                crate::runtime::command::KernelCommandSource::RelayClient,
                caller,
                None,
                None,
                &crate::local::LocalDaemonRequest::Call(crate::local::CallRequest {
                    command: crate::local::CallCommand::TakeOver {
                        call_id: "call-1".into(),
                    },
                }),
            );
            cmd.same_computer = false;
            cmd
        };

        let phone_via_relay = relay_cmd(
            phone_thumbprint,
            Some(crate::local::KernelConnectionClass::Terminal),
        );
        assert!(
            from_the_phone(&device, &phone_via_relay),
            "phone screen over relay fallback must still route to the phone handset"
        );

        let laptop_via_relay = relay_cmd(
            "laptop-thumbprint-02",
            Some(crate::local::KernelConnectionClass::Terminal),
        );
        assert!(
            !from_the_phone(&device, &laptop_via_relay),
            "remote laptop over relay must keep remote audio ownership"
        );

        let external_with_thumbprint = relay_cmd(
            phone_thumbprint,
            Some(crate::local::KernelConnectionClass::ExternalAgent),
        );
        assert!(
            !from_the_phone(&device, &external_with_thumbprint),
            "non-terminal callers must not inherit phone handset ownership"
        );

        note_call_card_answer_origin(
            &calls,
            &device,
            &phone_via_relay,
            "call-hand-over-call-1",
            "take_over",
        );
        assert!(
            !calls.take_pending_remote_card("call-1"),
            "hand-over card answered from phone screen over relay must use handset mic"
        );

        note_call_card_answer_origin(
            &calls,
            &device,
            &laptop_via_relay,
            "call-hand-over-call-2",
            "take_over",
        );
        assert!(
            calls.take_pending_remote_card("call-2"),
            "hand-over card answered from laptop over relay must stay remote"
        );
    }

    #[test]
    fn call_agent_setup_error_message_maps_model_and_busy_reasons_plainly() {
        let fallback =
            "This phone could not update the call agent. Check Phone settings and try again.";
        let cases = [
            (
                "claude-p",
                DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: "claude-p account `default` offers no models. Check the account and retry".into(),
                },
                "This Claude account offers no models on this phone. Check the account in Accounts or choose another provider in Phone settings.",
            ),
            (
                "codex",
                DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: "unknown model \"gpt-99\" for provider codex; use one of: gpt-6".into(),
                },
                "This Codex account does not offer the chosen model on this phone. Choose an available model in Phone settings.",
            ),
            (
                "claude-p",
                DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: "the model list of claude-p account `default` is still loading; run the command again in a moment".into(),
                },
                "The model list for this Claude account is still loading. Try again in a moment.",
            ),
            (
                "opencode",
                DaemonError::LocalTransport {
                    operation: "resolve agent model",
                    message: "the model list of opencode account `default` could not be read: failed".into(),
                },
                "This phone could not read the model list for this OpenCode account. Check the account in Accounts and try again.",
            ),
            (
                "opencode",
                DaemonError::LocalTransport {
                    operation: crate::provider::OPENCODE_CATALOG_START,
                    message: "failed to spawn opencode".into(),
                },
                "This phone could not start OpenCode to read its models. Check OpenCode in Accounts and try again.",
            ),
            (
                "claude-p",
                DaemonError::LocalTransport {
                    operation: "update agent profile",
                    message: "agent `agent-1` has an active turn; update the profile after it finishes".into(),
                },
                "The call agent is busy right now. Try again when the agent is free.",
            ),
            (
                "unknown-provider",
                DaemonError::InternalInvariant {
                    operation: "calls.agent",
                    message: "unexpected".into(),
                },
                fallback,
            ),
        ];

        for (provider, error, expected) in cases {
            let got = call_agent_setup_error_message(provider, &error, fallback);
            assert_eq!(got.as_ref(), expected);
            assert!(!got.to_lowercase().contains("kernel"), "{got}");
            assert!(!got.contains(['`', '_', '/', '~']), "{got}");
            assert!(!got.contains("alias") && !got.contains("session"), "{got}");
        }
    }
}
