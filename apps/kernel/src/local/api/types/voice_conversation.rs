//! Live voice conversations (row 1248): a person talks with an agent, a live voice model answers aloud and the
//! agent does the work through normal turns in its pane. Calls and conversations share one engine.
use super::*;

/// Client microphone frames are 16 kHz mono signed 16-bit little-endian PCM, the same as dictation and call audio.
pub const VOICE_CONVERSATION_INPUT_RATE_HZ: u32 = 16_000;
/// One pushed frame holds at most this much PCM (about 2 s at 16 kHz), so a slow client cannot queue minutes.
pub const VOICE_CONVERSATION_MAX_FRAME_BYTES: usize = 64 * 1024;
/// The `WatchKernelResources` resource that streams one conversation's state, captions and audio to a client.
pub const VOICE_CONVERSATION_RESOURCE: &str = "voice_conversation";

/// The agent a conversation addresses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConversationTarget {
    pub session_id: String,
    pub agent_id: String,
}

/// Which engine runs the conversation. `StepByStep` runs when no live voice service key is saved or the service
/// failed to connect; the reason says which.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceConversationEngine {
    Live {
        provider_id: String,
        /// The session talks to a drill stand-in, never the provider's own service.
        stand_in: bool,
    },
    StepByStep {
        reason: String,
    },
    /// Speaker on with no conversation: the agent's replies are read aloud as they stream, with the person's
    /// speech output `service` (`local`, `openai`, `elevenlabs`).
    ReadAloud {
        service: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceConversationState {
    Listening,
    Thinking,
    Speaking,
}

/// Who started the conversation: the person from a client, or one of their agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceConversationStarter {
    Person,
    Agent {
        session_id: String,
        agent_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConversationView {
    pub conversation_id: String,
    pub target: VoiceConversationTarget,
    pub agent_name: String,
    pub engine: VoiceConversationEngine,
    pub state: VoiceConversationState,
    /// False: the kernel sends no audio and the conversation continues on captions.
    pub speaker: bool,
    pub started_by: VoiceConversationStarter,
    pub started_at_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCaptionSpeaker {
    Person,
    Voice,
}

/// One change on the `voice_conversation` resource feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceConversationFeedEvent {
    Ready {
        conversation: VoiceConversationView,
    },
    State {
        state: VoiceConversationState,
    },
    /// The whole caption line so far; a later caption with the same `line` replaces it.
    Caption {
        line: u64,
        speaker: VoiceCaptionSpeaker,
        text: String,
    },
    /// Model audio; the client plays it in order and drops queued audio on `StopPlayback`.
    Audio {
        seq: u64,
        sample_rate_hz: u32,
        pcm_base64: String,
    },
    StopPlayback,
    Ended {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceConversationCommand {
    /// Starts a live voice conversation with an agent from the client that holds the microphone. The conversation
    /// joins the agent's Room as the person, so the agent's requests arrive as that person's prompts.
    Start {
        target: VoiceConversationTarget,
    },
    /// One microphone frame (16 kHz mono s16le) from the client that started the conversation.
    PushAudio {
        conversation_id: String,
        seq: u64,
        pcm_base64: String,
    },
    /// Speaker off: the kernel sends no audio and the conversation continues on captions.
    SetSpeaker {
        conversation_id: String,
        speaker: bool,
    },
    /// Speaker on with no conversation: read `target`'s replies aloud as they stream, on this feed, until ended.
    ReadAloud {
        target: VoiceConversationTarget,
    },
    End {
        conversation_id: String,
    },
    List,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConversationRequest {
    pub command: VoiceConversationCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum VoiceConversationResult {
    Conversation {
        conversation: VoiceConversationView,
    },
    Conversations {
        conversations: Vec<VoiceConversationView>,
    },
    AudioAccepted {
        conversation_id: String,
        seq: u64,
    },
    Ended {
        conversation_id: String,
    },
}
