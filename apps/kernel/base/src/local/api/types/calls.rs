// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1040: phone calls on the kernel that owns the modem (row 1029).
use super::*;

/// The most calls one `History` page returns.
pub const CALL_HISTORY_MAX_LIMIT: u32 = 200;

/// Shared by the ringing and handover cards. The viewer can name a remote phone once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallCard {
    pub number: Option<String>,
    pub contact_name: Option<String>,
    pub machine_id: String,
    pub machine_name: Option<String>,
    /// Local 1066 (row 1801): why the ringing card does not offer the call agent; none = it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_unavailable: Option<CallAgentUnavailable>,
}

/// Why the call agent cannot take a call, in plain words, and the settings page that helps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentUnavailable {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<CallAgentRemedy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallAgentRemedy {
    Wifi,
    CallAgent,
    Accounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallRequest {
    pub command: CallCommand,
}

impl CallRequest {
    /// Call ops an owner's agent may send (through the owner's gateway, from any of the owner's
    /// kernels): requesting a call from this phone's call agent, read-only call status,
    /// Recents history, and call transcripts (Row 1370), and deleting an ended call (row 1802). What was
    /// said is held back, and nothing is deleted, unless the person asked in that agent's turn, and always
    /// while the phone is locked (row 1936, `CallTexts`).
    /// Active call control stays with the person
    /// or the designated call agent's `chariox.call.*` tools.
    pub fn open_to_agents(&self) -> bool {
        matches!(
            self.command,
            CallCommand::RequestCall { .. }
                | CallCommand::Status
                | CallCommand::History { .. }
                | CallCommand::Read { .. }
                | CallCommand::Delete { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallCommand {
    /// The voice-capable modem, whether the kernel watches it, and the open calls.
    Status,
    /// Dials a number. The person's own call is never blocked by policy; an agent never
    /// calls an emergency number.
    Place {
        number: String,
        handler: CallHandlerChoice,
    },
    /// Answers a ringing call; the first answer from any client wins.
    Answer {
        call_id: String,
        handler: CallHandlerChoice,
    },
    Decline {
        call_id: String,
    },
    Hangup {
        call_id: String,
    },
    /// The person presses keys on the keypad during an active call.
    SendDtmf {
        call_id: String,
        tones: String,
    },
    /// The person's microphone mute and loudspeaker, as the full new state.
    SetAudioRoute {
        call_id: String,
        muted: bool,
        speaker: bool,
    },
    /// The person takes the call from the agent: on the phone itself the handset microphone comes back;
    /// on another client the phone kernel streams the call audio both ways over the relay (row 1052).
    TakeOver {
        call_id: String,
    },
    /// The person hands an active person-handled call to the configured call agent mid-call:
    /// the handset microphone is cut and the call agent's live voice (or cascade fallback) takes over (row 1425).
    HandToAgent {
        call_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instruction: String,
    },
    /// Attaches exclusive bidirectional call audio streaming to this client for an active call (row 1052).
    AttachAudio {
        call_id: String,
    },
    /// Sends one bounded mono S16_LE PCM frame from the attached remote client into the call uplink (row 1052).
    PushAudio {
        call_id: String,
        stream_id: String,
        seq: u64,
        sample_rate_hz: u32,
        pcm_base64: String,
    },
    /// Detaches remote call audio from this client, optionally returning audio to the phone handset (row 1052).
    DetachAudio {
        call_id: String,
        stream_id: String,
        #[serde(default)]
        hand_to_phone: bool,
    },
    /// The person steers the agent on the call ("say Thursday is fine").
    Instruct {
        call_id: String,
        text: String,
    },
    /// The person's call rules, including the agent that answers from the ringing card.
    SetPolicy {
        policy: crate::calls::CallPolicy,
    },
    /// Asks this phone's call agent to call a number with a goal: any agent of the owner, on any of the owner's
    /// kernels. `requester` gets an agent message that says how the call ended, without what was said; the agent that
    /// sent this request may then `read` that call.
    RequestCall {
        number: String,
        goal: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester: Option<CallRequester>,
    },
    /// One call and its transcript lines after `after_seq`, for a client that (re)connects.
    Read {
        call_id: String,
        #[serde(default)]
        after_seq: u64,
    },
    /// Ended and open calls, newest first, started before `before_ms` when given.
    History {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_ms: Option<u64>,
        limit: u32,
    },
    /// Marks missed calls seen on this phone (clears Phone missed-call Inbox cards and drops the
    /// Phone icon missed count across every client; row 1225).
    MarkMissedSeen,
    /// Deletes one ended call from this phone: its entry, its text and its notices (row 1802). Asking again for a
    /// call that was deleted answers the same.
    Delete {
        call_id: String,
    },
    /// Let the owner receive a call refusal for an unknown action instead of losing the request at decode.
    #[serde(other)]
    Unsupported,
}

/// The agent that asked for a call, where the outcome message goes: its kernel (none = this one), Room and id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallRequester {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_id: Option<String>,
    pub session_id: String,
    pub agent_id: String,
}

/// Who takes the call: the person, or this phone's call agent with the person's instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallHandlerChoice {
    Person,
    Agent { instruction: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallResult {
    Status {
        status: Box<CallServiceStatus>,
    },
    Call {
        call: Box<CallSnapshot>,
        lines: Vec<CallTranscriptLine>,
        next_seq: u64,
    },
    History {
        calls: Vec<CallSnapshot>,
    },
    /// The call agent is dialling for a `request_call`; `request_id` is the call's id.
    CallRequested {
        request_id: String,
        call: Box<CallSnapshot>,
    },
    /// An agent may not call an emergency number. Nothing was dialled; the client offers
    /// the person's own Call (`Place` with the person as handler).
    EmergencyNumber {
        number: String,
    },
    /// Exclusive remote call audio stream opened for this client (row 1052).
    AudioAttached {
        call_id: String,
        stream_id: String,
        sample_rate_hz: u32,
        channels: u16,
    },
    /// One remote uplink PCM frame accepted into the call's playback stream (row 1052).
    AudioAccepted {
        seq: u64,
    },
    /// The call is gone from this phone (row 1802).
    Deleted {
        call_id: String,
    },
}

/// Read-only versioned Chariox default system prompt for the call agent (row 1281).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallDefaultSystemPrompt {
    pub version: String,
    pub prompt: String,
}

impl CallDefaultSystemPrompt {
    pub fn current() -> Self {
        Self {
            version: crate::calls::CALL_AGENT_DEFAULT_PROMPT_VERSION.to_owned(),
            prompt: crate::calls::CALL_AGENT_DEFAULT_PROMPT.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallServiceStatus {
    pub modem: CallModemState,
    pub policy: crate::calls::CallPolicy,
    /// Present until the owner saves new rules after a load failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_warning: Option<String>,
    /// This phone's call agent and whether it can take a call now; none = no call agent chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_agent: Option<CallAgentStatus>,
    pub open_calls: Vec<OpenCall>,
    /// Unhandled missed incoming calls since the person last viewed Recents or called back (row 1225).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub missed_count: u32,
    /// How many deleted calls this phone remembers. When it changes, an open call list on any machine reads the
    /// calls again (row 1802).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub deleted_calls: u32,
    /// Kept call texts cannot be read now because the person's Vault is closed. When it changes, an open call is
    /// read again (row 1802).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub texts_locked: bool,
    /// Versioned read-only Chariox default system prompt for the call agent (row 1281).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_system_prompt: Option<CallDefaultSystemPrompt>,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// This phone's call agent as the person chose it (Phone settings), its name, and whether it can take a call now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentStatus {
    pub provider: String,
    pub model: String,
    /// The provider account; none = the provider's default account on this phone.
    pub account_id: Option<String>,
    pub name: String,
    pub state: CallAgentState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CallAgentState {
    Ready,
    /// On a call, or working on something else.
    Busy,
    /// Why it cannot take a call, in plain words with what to do.
    Unavailable {
        reason: String,
        /// Local 1066 (row 1801): the settings page that helps, when one does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remedy: Option<CallAgentRemedy>,
    },
}

/// An open call and what was said on it so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenCall {
    pub call: CallSnapshot,
    pub lines: Vec<CallTranscriptLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallModemState {
    /// The kernel watches this modem and rings for its incoming calls.
    Watching {
        modem_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// No voice-capable modem (or no ModemManager) on this machine.
    NoModem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallState {
    RingingIn,
    Dialing,
    RingingOut,
    Active,
    Ended { reason: CallEndReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallEndReason {
    /// The person ended it from a Chariox client.
    HungUp,
    /// The other side ended it, or it ended outside Chariox (the phone shell).
    RemoteEnded,
    /// The person declined it while it rang.
    Declined,
    /// It rang out with no answer.
    Missed,
    /// The person's call policy declined it (a blocked number, or every call declined).
    DeclinedByPolicy,
    /// The network or the modem ended it.
    Dropped,
    /// The agent's voice stopped (an audio or speech error, or the call's time limit): the kernel hung up.
    VoiceStopped,
}

/// Closed list of why an outgoing call ended before anyone answered (Local 1114, row 2542).
/// Carries no number, name, or free text; the sentence for each cause lives in `CallEndCause::detail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallEndCause {
    /// The called person's line is busy (`USER_BUSY`, SIP 486).
    Busy,
    /// The called person declined or rejected the call (`REJECTED_BY_USER`, `CALL_REJECTED`, `INCOMING_REJECTED`, SIP 603).
    Declined,
    /// The modem reported refused or busy without a QMI cause distinguishing the two.
    BusyOrRefused,
    /// The call rang out with no answer (`NO_USER_RESPONDING`, `USER_ALERTING_NO_ANSWER`).
    NoAnswer,
    /// The operator rejected the call for credit, barring, or network policy (`NO_FUNDS`, barring, network rejection).
    CreditOrBarred,
    /// A network or mobile service failure unrelated to SIM credit.
    Network,
    /// The network the call was dialled on carries data and no calls.
    #[serde(rename = "call_no_voice_here")]
    NoVoiceHere,
}

impl CallEndCause {
    pub const ALL: [Self; 7] = [
        Self::Busy,
        Self::Declined,
        Self::BusyOrRefused,
        Self::NoAnswer,
        Self::CreditOrBarred,
        Self::Network,
        Self::NoVoiceHere,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Declined => "declined",
            Self::BusyOrRefused => "busy_or_refused",
            Self::NoAnswer => "no_answer",
            Self::CreditOrBarred => "credit_or_barred",
            Self::Network => "network",
            Self::NoVoiceHere => "call_no_voice_here",
        }
    }

    /// Plain sentence for each cause, shared by call notifications and Phone UI.
    pub const fn detail(self) -> &'static str {
        match self {
            Self::Busy => "The line is busy.",
            Self::Declined => "The call was declined.",
            Self::BusyOrRefused => {
                "The call did not go through. The line was busy or the call was refused."
            }
            Self::NoAnswer => "Nobody answered.",
            Self::CreditOrBarred => {
                "The call did not go through. The operator ended it. Check the SIM's credit or try again."
            }
            Self::Network => {
                "The call did not go through. Check mobile service or the number and try again."
            }
            Self::NoVoiceHere => {
                "This network carries only data here, so ordinary calls can’t be made or received."
            }
        }
    }
}

/// Who is on the call for the person's side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallHandler {
    /// Ringing, or ended before anyone took it.
    None,
    Person,
    /// The person's auto-answer rule answered it for the kernel's call voice.
    AutoAnswer,
    /// A Room agent talks for the person, under the person's instruction.
    Agent {
        session_id: String,
        agent_id: String,
        instruction: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAudioRoute {
    pub muted: bool,
    pub speaker: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallVoiceMode {
    /// No kernel voice on the call: a person talks, or nobody.
    None,
    /// Speech to text, the agent, text to speech (design 1029 mode b).
    Cascade,
    /// A live voice model talks with the caller while the call agent supervises it (row 1053).
    Duplex,
}

/// A point in one reply of an agent call's voice (docs/VOICE.md, Response latency).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallVoiceStage {
    /// The last caller frame with speech.
    SpeechEnd,
    /// The voice decided the caller's turn ended.
    Endpoint,
    /// Speech recognition returned the caller's words (cascade).
    Recognized,
    /// The words reached the agent (cascade).
    Delivered,
    /// The agent's first output (cascade).
    ModelFirstToken,
    /// The reply's first synthesized audio (the live voice: its first audio).
    SynthFirstAudio,
    /// The reply's first audio frame went to the line.
    FirstAudioOut,
}

/// The time between two stages over a call's timed replies; `count` is how many replies had both marks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallVoiceStageTiming {
    pub from: CallVoiceStage,
    pub to: CallVoiceStage,
    pub count: u32,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
}

/// Response timing of an agent call's voice: the interval between each pair of successive stages a reply had, then
/// the end of speech to the line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallVoiceTiming {
    pub replies: u32,
    pub greetings: u32,
    pub interrupted: u32,
    pub unanswered: u32,
    pub stages: Vec<CallVoiceStageTiming>,
}

/// Who chose the call's handler (or ended it), and from where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallActor {
    /// The person, from a Chariox client (`client` names its connection) or the ringing card.
    Person { client: String },
    /// The person's call policy.
    Policy,
    /// The phone shell (another dialler on the same modem).
    PhoneShell,
    /// The agent bound to the call.
    Agent { agent_id: String },
}

/// The audit fields of one call (design 1029 section 6). No audio is ever stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAudit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler_chosen_by: Option<CallActor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_by: Option<CallActor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    pub voice_mode: CallVoiceMode,
    pub voice_services: Vec<String>,
    pub disclosure_played: bool,
    pub tools_used: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Always false: call audio stays in bounded memory and is dropped at the call's end.
    pub audio_kept: bool,
    /// The person's guidance to the agent during the call (or while it rang), in order; never said to the caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guidance: Vec<String>,
    /// Why the call's voice is not the live voice the call rules chose (no key, the service refused or dropped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_fallback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_timing: Option<CallVoiceTiming>,
    /// Version of the Chariox default call-agent system prompt used on this call (row 1281).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallAudioOwner {
    /// The phone's own earpiece/speaker and microphone carry the call.
    Phone,
    /// The phone kernel's call voice (agent) carries the call.
    Agent,
    /// One remote client streams call audio both ways over the relay (row 1052).
    Remote { stream_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallSnapshot {
    pub call_id: String,
    pub direction: CallDirection,
    /// `None` for a withheld caller.
    pub number: Option<String>,
    pub contact_name: Option<String>,
    pub state: CallState,
    pub handler: CallHandler,
    pub audio: CallAudioRoute,
    /// Where the call's audio currently goes (row 1052).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_owner: Option<CallAudioOwner>,
    pub started_at_ms: u64,
    pub answered_at_ms: Option<u64>,
    pub ended_at_ms: Option<u64>,
    pub audit: CallAudit,
    /// The person chose "Agent answers" and no agent could take the call: why, in plain words. The call goes on
    /// ringing for Answer or Decline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_unavailable: Option<String>,
    /// The call has a text and it is not in this answer: why (row 1802).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_locked: Option<CallTextLock>,
    /// Why an outgoing call ended before anyone answered (Local 1114, row 2542).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_cause: Option<CallEndCause>,
}

/// Why the text of an ended call, or a text message that was read, cannot be read now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallTextLock {
    /// The person's Vault is closed.
    Vault,
    /// It was locked with a Vault that this kernel no longer has.
    OtherVault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallTranscriptSpeaker {
    Caller,
    Agent,
    PersonInstruction,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallTranscriptLine {
    pub seq: u64,
    pub at_ms: u64,
    pub speaker: CallTranscriptSpeaker,
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
}
