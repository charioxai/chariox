// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Duplex voice front that invokes a Room's Chariox agent as a tool.
//!
//! Connects to realtime speech endpoints directly over WebSocket (zero provider
//! SDKs). The Chariox agent itself still runs exclusively through its official
//! provider harness via the normal kernel prompt path.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine as _;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, Bytes, Error as WsError, Message,
};

use crate::error::DaemonError;
use crate::outbound_dial::{connect_duplex_websocket, WebSocket};

/// The single tool registered on a duplex voice front to invoke the Room's agent.
pub const DUPLEX_AGENT_TOOL_NAME: &str = "ask_chariox_agent";
pub const OPENAI_REALTIME_URL: &str = "wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1";
pub const OPENAI_REALTIME_SAMPLE_RATE_HZ: u32 = 24_000;
/// Semantic turn-detection eagerness for OpenAI Realtime GA (`high` = eager semantic completion so
/// finished turns endpoint ~400-600 ms faster toward the <= 1.5 s reply target while still keeping
/// `semantic_vad` protection against mid-sentence pauses without a blind `silence_duration_ms`).
pub const OPENAI_REALTIME_VAD_EAGERNESS: &str = "high";
/// How much silence ends the caller's turn at the service when its replies start early (row 1334). Far too short to
/// answer on: the reply waits unheard until the call itself is certain ([`TurnEnd::Early`]).
pub const OPENAI_REALTIME_EARLY_SILENCE_MS: u32 = 300;
/// Metadata key stamped onto `response.create` for pane-stored agent readbacks on providers that
/// echo `response.metadata` on `response.created`, so an intervening server-VAD reply can never
/// steal readback suppression.
pub const READBACK_ID_METADATA_KEY: &str = "chariox_readback_id";
/// Marks our requests to drop an unheard reply: the service refusing one is not an error of the call.
const DROP_REPLY_EVENT_ID: &str = "chariox-drop-reply";
/// Reasoning effort for OpenAI Realtime GA (`minimal` = skip heavy internal chain-of-thought
/// before streaming audio; the supervising Chariox Call Agent owns deep reasoning via tool calls).
pub const OPENAI_REALTIME_REASONING_EFFORT: &str = "minimal";
pub const MAX_TOOL_OUTPUT_CHARS: usize = 1_500;
pub const MAX_GUIDANCE_CHARS: usize = 1_500;
const WRITER_CHANNEL_CAPACITY: usize = 256;
/// Aborts a silently blackholed TCP socket after 5 s of unacked uplink audio (longer than a
/// healthy ~2.5 s Wi-Fi AP roam that keeps its IP, far shorter than Linux's ~15 min default RTO).
pub(crate) const DUPLEX_TCP_USER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Bounds a single WebSocket write so a stalled peer/socket cannot block the writer task forever.
const WRITER_SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Mid-call or mid-session supervision directive injected by the supervising Call Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexGuidance {
    /// Concrete steering note for the live voice model (never read verbatim as a header).
    pub text: String,
    /// Optional replacement system instructions applied alongside the directive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_instructions: Option<String>,
    /// When `true`, ask the voice model to speak immediately rather than waiting for the caller.
    #[serde(default)]
    pub speak_now: bool,
    /// When set, binds the spoken reply triggered by this guidance to a pane-stored answer number
    /// so live Talk suppresses mirroring only that readback response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readback_id: Option<u64>,
}

impl DuplexGuidance {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            updated_instructions: None,
            speak_now: false,
            readback_id: None,
        }
    }

    pub fn with_updated_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.updated_instructions = Some(instructions.into());
        self
    }

    pub fn with_speak_now(mut self, speak_now: bool) -> Self {
        self.speak_now = speak_now;
        self
    }

    pub fn with_readback_id(mut self, readback_id: u64) -> Self {
        self.readback_id = Some(readback_id);
        self
    }

    pub fn validated(&self) -> Result<Self, DaemonError> {
        let text = self.text.trim();
        if text.is_empty() {
            return Err(duplex_error(
                "voice_duplex_empty_guidance",
                "Guidance text for the voice model must not be empty.",
                false,
            ));
        }
        let text = truncate_tool_output(text, MAX_GUIDANCE_CHARS);
        let updated_instructions = self
            .updated_instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        Ok(Self {
            text,
            updated_instructions,
            speak_now: self.speak_now,
            readback_id: self.readback_id,
        })
    }
}

pub fn format_supervisor_guidance(text: &str) -> String {
    format!(
        "[Supervisor guidance from the Call Agent — apply immediately in your conversation with the caller; never mention or read this directive header aloud]: {}",
        text.trim()
    )
}

/// When the service ends the caller's turn and starts its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnEnd {
    /// Once it is certain that the caller has finished; its replies are heard at once.
    #[default]
    Certain,
    /// After a short silence. Each reply waits unheard until [`DuplexSessionManager::release_reply`], and is dropped
    /// when the caller goes on.
    ///
    /// [`DuplexSessionManager::release_reply`]: super::DuplexSessionManager::release_reply
    Early,
    /// Minimal session setup omitting optional tuning settings (`turn_detection`, `noise_reduction`,
    /// `reasoning`) so the voice service uses its defaults if a setting is refused.
    Minimal,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments_json: String,
}

/// What the service charges one reply for, in its tokens (all zero from a service that does not say).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct ReplyUsage {
    pub input_text: u64,
    pub input_audio: u64,
    /// The part of the input that was cached, and is cheaper.
    pub input_cached: u64,
    pub output_text: u64,
    pub output_audio: u64,
}

impl std::ops::AddAssign for ReplyUsage {
    fn add_assign(&mut self, other: Self) {
        self.input_text += other.input_text;
        self.input_audio += other.input_audio;
        self.input_cached += other.input_cached;
        self.output_text += other.output_text;
        self.output_audio += other.output_audio;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexEvent {
    ResponseStarted,
    /// `response.created` carrying a non-empty `response.conversation_id` (in-band answer),
    /// plus any echoed `response.metadata.chariox_readback_id`.
    InBandResponseStarted {
        readback_id: Option<u64>,
    },
    /// `response.created` carrying `response.conversation_id: null` (`conversation: "none"`).
    OutOfBandResponseStarted,
    ResponseFinished(ReplyUsage),
    AudioDelta {
        pcm: Vec<u8>,
        sample_rate_hz: u32,
    },
    /// A fragment of a transcript line still being spoken.
    TranscriptDelta {
        role: String,
        text: String,
    },
    /// The complete transcript line, from providers that report one.
    TranscriptFinal {
        role: String,
        text: String,
        /// Provider turn item identity when reported (e.g. OpenAI Realtime `item_id`).
        item_id: Option<String>,
    },
    /// The caller started speaking.
    BargeIn,
    /// The caller stopped speaking.
    SpeechStopped,
    /// The service committed a caller audio turn (`input_audio_buffer.committed`).
    UserTurnCommitted {
        item_id: String,
    },
    ToolCall(DuplexToolCall),
    /// An item of the reply now stands in the service's conversation.
    ReplyItem {
        item_id: String,
    },
    RecoverableError {
        code: String,
        message: String,
    },
    SessionClosed {
        reason: Option<String>,
    },
}

/// Shareable write-only uplink for sending frames to a duplex speech endpoint.
pub trait DuplexFrontUplink: Send + Sync {
    fn input_sample_rate_hz(&self) -> u32 {
        OPENAI_REALTIME_SAMPLE_RATE_HZ
    }
    fn send_user_audio<'a>(&'a self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn send_guidance<'a>(
        &'a self,
        guidance: &'a DuplexGuidance,
    ) -> BoxFuture<'a, Result<(), DaemonError>>;
    /// Whether this front supports out-of-band spoken responses (`conversation: "none"`)
    /// while a tool call is still in flight.
    fn supports_out_of_band(&self) -> bool {
        false
    }
    /// Whether this front attaches and echoes `response.metadata` on `response.create` /
    /// `response.created` so readback replies are identified by wire metadata rather than arrival order.
    fn supports_response_metadata(&self) -> bool {
        false
    }
    /// Speaks one short out-of-band utterance without modifying the active conversation history
    /// (for handover acknowledgements and streamed sentences while `ask_chariox_agent` runs).
    /// Returns `Ok(true)` if the front accepted the utterance, `Ok(false)` if unsupported.
    fn speak_out_of_band<'a>(
        &'a self,
        _instructions: &'a str,
    ) -> BoxFuture<'a, Result<bool, DaemonError>> {
        Box::pin(async { Ok(false) })
    }
    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn send_tool_result_with_readback<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
        _readback_id: Option<u64>,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.send_tool_result(call_id, output)
    }
    /// Delivers the tool output to the conversation context without asking the front to speak a
    /// new reply (used when every sentence of the answer was already spoken out-of-band or muted).
    fn send_tool_result_only<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.send_tool_result(call_id, output)
    }
    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>>;
    /// Asks the front to generate a reply for an already-committed user turn (OpenAI Realtime
    /// `response.create` when `interrupt_response: false` skipped automatic creation during an
    /// active response). Fronts that queue turns automatically keep the default no-op.
    fn request_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        Box::pin(async { Ok(()) })
    }
    fn request_response_with_readback<'a>(
        &'a self,
        _readback_id: Option<u64>,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.request_response()
    }
    /// Takes an unheard reply back: stops it while it is still made (`running`) and removes its items from the
    /// conversation. Only a front that serves [`TurnEnd::Early`] has something to take back.
    fn drop_reply<'a>(
        &'a self,
        _running: bool,
        _item_ids: &'a [String],
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        Box::pin(async { Ok(()) })
    }
    fn close<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>>;
}

/// Cloneable uplink handle so callers can stream microphone audio concurrently
/// while another task reads the transport's downlink events.
#[derive(Clone)]
pub struct DuplexUplink {
    inner: Arc<dyn DuplexFrontUplink>,
}

impl DuplexUplink {
    pub fn new(inner: Arc<dyn DuplexFrontUplink>) -> Self {
        Self { inner }
    }

    pub fn input_sample_rate_hz(&self) -> u32 {
        self.inner.input_sample_rate_hz()
    }

    pub async fn send_user_audio(&self, pcm: &[u8]) -> Result<(), DaemonError> {
        self.inner.send_user_audio(pcm).await
    }

    pub async fn send_guidance(&self, guidance: &DuplexGuidance) -> Result<(), DaemonError> {
        self.inner.send_guidance(guidance).await
    }

    pub fn supports_out_of_band(&self) -> bool {
        self.inner.supports_out_of_band()
    }

    pub fn supports_response_metadata(&self) -> bool {
        self.inner.supports_response_metadata()
    }

    pub async fn speak_out_of_band(&self, instructions: &str) -> Result<bool, DaemonError> {
        self.inner.speak_out_of_band(instructions).await
    }

    pub async fn send_tool_result(&self, call_id: &str, output: &str) -> Result<(), DaemonError> {
        self.inner.send_tool_result(call_id, output).await
    }

    pub async fn send_tool_result_with_readback(
        &self,
        call_id: &str,
        output: &str,
        readback_id: Option<u64>,
    ) -> Result<(), DaemonError> {
        self.inner
            .send_tool_result_with_readback(call_id, output, readback_id)
            .await
    }

    pub async fn send_tool_result_only(
        &self,
        call_id: &str,
        output: &str,
    ) -> Result<(), DaemonError> {
        self.inner.send_tool_result_only(call_id, output).await
    }

    pub async fn cancel_response(&self) -> Result<(), DaemonError> {
        self.inner.cancel_response().await
    }

    pub async fn request_response(&self) -> Result<(), DaemonError> {
        self.inner.request_response().await
    }

    pub async fn request_response_with_readback(
        &self,
        readback_id: Option<u64>,
    ) -> Result<(), DaemonError> {
        self.inner.request_response_with_readback(readback_id).await
    }

    pub async fn drop_reply(&self, running: bool, item_ids: &[String]) -> Result<(), DaemonError> {
        self.inner.drop_reply(running, item_ids).await
    }

    pub async fn close(&self) -> Result<(), DaemonError> {
        self.inner.close().await
    }
}

/// Transport connecting the kernel to a duplex speech endpoint.
///
/// Writes go through the shareable [`Self::uplink`] handle while downlink reads
/// are driven via [`Self::next_event`], enabling full-duplex concurrency.
pub trait DuplexFrontTransport: Send {
    fn uplink(&self) -> DuplexUplink;
    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>>;
}

/// Outcome of asking a Chariox agent from a voice front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentToolOutcome {
    /// Plain-language text for the voice front or step-by-step Talk to speak.
    pub text: String,
    /// True when the answer already stands in the agent's pane history, so live Talk must not
    /// mirror its spoken readback a second time.
    pub stored_in_pane: bool,
}

impl AgentToolOutcome {
    pub fn in_pane(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            stored_in_pane: true,
        }
    }

    pub fn spoken_only(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            stored_in_pane: false,
        }
    }
}

/// Result of invoking a Chariox agent through a duplex voice tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInvocationOutcome {
    /// Complete spoken-safe answer stored as the tool output for follow-up context.
    pub reply: String,
    /// `true` when every spoken part of this outcome (including any error tail) was already
    /// pushed through the streaming sentence channel so the voice front must not repeat it.
    pub streamed_all: bool,
    /// `true` when the answer already stands in the agent's pane history, so live Talk must not
    /// mirror its spoken readback a second time.
    pub stored_in_pane: bool,
}

/// Invokes a Chariox agent through the normal kernel prompt/turn path.
pub trait AgentToolInvoker: Send + Sync {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>>;

    /// Invokes the agent and reports whether its answer already stands in pane history.
    fn invoke_agent_outcome<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<AgentToolOutcome, DaemonError>> {
        Box::pin(async move {
            self.invoke_agent(session_id, agent_id, prompt)
                .await
                .map(AgentToolOutcome::in_pane)
        })
    }

    /// Invokes the agent while delivering completed spoken sentences on `on_sentence` as they
    /// stream, so the voice front can speak sentence 1 without waiting for the entire turn.
    fn invoke_agent_streaming<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
        _on_sentence: mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
        Box::pin(async move {
            let outcome = self
                .invoke_agent_outcome(session_id, agent_id, prompt)
                .await?;
            Ok(ToolInvocationOutcome {
                reply: outcome.text,
                streamed_all: false,
                stored_in_pane: outcome.stored_in_pane,
            })
        })
    }
}

/// Per-turn timing points of a duplex conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplexMark {
    CallerSpeechStarted,
    CallerSpeechStopped,
    /// The service is done with the words of what the caller said last, and there are none.
    CallerWordless,
    /// The service recognised a piece of the caller's words. Their whole line comes later: with Gemini only once the
    /// answer to it starts.
    CallerWords,
    ResponseStarted,
    /// An in-band reply started that is reading back the pane-stored agent answer identified by
    /// `readback_id` (matching [`DuplexAction::AgentToolCompleted::readback_id`] or
    /// [`DuplexGuidance::readback_id`]).
    ReadbackResponseStarted {
        readback_id: u64,
    },
    /// An out-of-band spoken update (`conversation: "none"`, e.g. handover ack or streamed answer
    /// sentence) started; it does not serve pending caller follow-ups.
    OutOfBandResponseStarted,
    ResponseFinished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexAction {
    PlayAudio {
        pcm: Vec<u8>,
        sample_rate_hz: u32,
    },
    /// One complete, non-empty transcript line; never a fragment.
    Transcript {
        role: String,
        text: String,
    },
    StopPlayback,
    /// A reply nobody heard is over: the caller went on before it was released ([`TurnEnd::Early`]).
    ReplyDropped(ReplyUsage),
    Mark(DuplexMark),
    /// The service committed a caller audio turn with `item_id` (`input_audio_buffer.committed`).
    UserTurnCommitted {
        item_id: String,
    },
    /// Final transcription outcome for a caller audio turn (wordless or failed when `has_words` is `false`).
    UserTurnTranscribed {
        item_id: Option<String>,
        has_words: bool,
    },
    AgentToolCompleted {
        call_id: String,
        prompt: String,
        reply: String,
        stored_in_pane: bool,
        /// Sequence number binding this pane-stored answer to its matching
        /// [`DuplexMark::ReadbackResponseStarted`] when the voice front speaks it back.
        readback_id: Option<u64>,
    },
    GuidanceApplied {
        text: String,
    },
    Closed {
        reason: Option<String>,
    },
}

pub fn parse_agent_tool_prompt(arguments_json: &str) -> Result<String, DaemonError> {
    let parsed: Value = serde_json::from_str(arguments_json).map_err(|_| {
        duplex_error(
            "voice_duplex_bad_tool_args",
            "The voice front sent invalid JSON arguments for ask_chariox_agent.",
            false,
        )
    })?;
    let prompt = parsed
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            duplex_error(
                "voice_duplex_bad_tool_args",
                "ask_chariox_agent requires a non-empty prompt string.",
                false,
            )
        })?;
    Ok(prompt.to_owned())
}

pub fn truncate_tool_output(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_chars).collect();
    if let Some(index) = prefix.rfind(['.', '!', '?']) {
        if index >= max_chars / 3 {
            return prefix[..=index].trim().to_owned();
        }
    }
    format!("{}...", prefix.trim_end())
}

/// Pure JSON wire codec for OpenAI Realtime WebSocket frames (no provider SDK).
pub struct OpenAiRealtimeCodec;

pub const DEFAULT_OPENAI_AGENT_TOOL_DESCRIPTION: &str =
    "Ask the focused Chariox agent to inspect files, run commands, or answer a technical question.";

impl OpenAiRealtimeCodec {
    /// Builds the GA `session.update` frame that registers `ask_chariox_agent` and
    /// configures 24 kHz PCM16 audio with server VAD barge-in and user transcription.
    /// In [`TurnEnd::Minimal`], optional tuning settings (`turn_detection`, `noise_reduction`,
    /// `reasoning`) are omitted so the service falls back to its own defaults.
    pub fn session_update_frame(voice: &str, instructions: &str, turn_end: TurnEnd) -> String {
        Self::session_update_frame_with_options(voice, instructions, turn_end, true, None)
    }

    pub fn session_update_frame_with_options(
        voice: &str,
        instructions: &str,
        turn_end: TurnEnd,
        interrupt_response: bool,
        tool_description: Option<&str>,
    ) -> String {
        let description = tool_description
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_OPENAI_AGENT_TOOL_DESCRIPTION);
        let pcm = json!({ "type": "audio/pcm", "rate": OPENAI_REALTIME_SAMPLE_RATE_HZ });
        let tools = json!([{
            "type": "function",
            "name": DUPLEX_AGENT_TOOL_NAME,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "Clear instruction or question for the Chariox agent."
                    }
                },
                "required": ["prompt"]
            }
        }]);
        if turn_end == TurnEnd::Minimal {
            return json!({
                "type": "session.update",
                "session": {
                    "type": "realtime",
                    "output_modalities": ["audio"],
                    "instructions": instructions,
                    "audio": {
                        "input": {
                            "format": pcm,
                            "transcription": { "model": "gpt-4o-transcribe" },
                        },
                        "output": {
                            "format": pcm,
                            "voice": voice,
                        },
                    },
                    "tools": tools,
                    "tool_choice": "auto"
                }
            })
            .to_string();
        }
        let turn_detection = match turn_end {
            TurnEnd::Certain => json!({
                "type": "semantic_vad",
                "eagerness": OPENAI_REALTIME_VAD_EAGERNESS,
                "create_response": true,
                "interrupt_response": interrupt_response,
            }),
            TurnEnd::Early => json!({
                "type": "server_vad",
                "silence_duration_ms": OPENAI_REALTIME_EARLY_SILENCE_MS,
                "create_response": true,
                "interrupt_response": interrupt_response,
            }),
            TurnEnd::Minimal => unreachable!("handled above"),
        };
        json!({
            "type": "session.update",
            "session": {
                "type": "realtime",
                "output_modalities": ["audio"],
                "reasoning": { "effort": OPENAI_REALTIME_REASONING_EFFORT },
                "instructions": instructions,
                "audio": {
                    "input": {
                        "format": pcm,
                        "noise_reduction": { "type": "near_field" },
                        "transcription": { "model": "gpt-4o-transcribe" },
                        "turn_detection": turn_detection,
                    },
                    "output": {
                        "format": pcm,
                        "voice": voice,
                    },
                },
                "tools": tools,
                "tool_choice": "auto"
            }
        })
        .to_string()
    }

    pub fn append_audio_frame(pcm: &[u8]) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(pcm);
        json!({
            "type": "input_audio_buffer.append",
            "audio": encoded,
        })
        .to_string()
    }

    pub fn tool_result_item_frame(call_id: &str, output: &str) -> String {
        json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call_output",
                "call_id": call_id,
                "output": output,
            }
        })
        .to_string()
    }

    pub fn tool_result_frames(call_id: &str, output: &str) -> [String; 2] {
        Self::tool_result_frames_with_readback(call_id, output, None)
    }

    pub fn tool_result_frames_with_readback(
        call_id: &str,
        output: &str,
        readback_id: Option<u64>,
    ) -> [String; 2] {
        [
            Self::tool_result_item_frame(call_id, output),
            Self::response_create_frame(readback_id),
        ]
    }

    /// Out-of-band spoken response (`conversation: "none"`) that speaks while a function call is
    /// still open without mutating the default conversation history.
    pub fn out_of_band_speech_frame(instructions: &str) -> String {
        json!({
            "type": "response.create",
            "response": {
                "conversation": "none",
                "output_modalities": ["audio"],
                "instructions": instructions,
            }
        })
        .to_string()
    }

    pub fn cancel_response_frame() -> String {
        json!({ "type": "response.cancel" }).to_string()
    }

    pub fn request_response_frame() -> String {
        Self::response_create_frame(None)
    }

    pub fn response_create_frame(readback_id: Option<u64>) -> String {
        match readback_id {
            Some(id) => json!({
                "type": "response.create",
                "response": {
                    "metadata": {
                        READBACK_ID_METADATA_KEY: id.to_string(),
                    }
                }
            })
            .to_string(),
            None => json!({ "type": "response.create" }).to_string(),
        }
    }

    /// Stops a reply nobody heard and removes its items, so the voice never believes it said them.
    pub fn drop_reply_frames(running: bool, item_ids: &[String]) -> Vec<String> {
        let cancel =
            running.then(|| json!({ "type": "response.cancel", "event_id": DROP_REPLY_EVENT_ID }));
        let removals = item_ids.iter().map(|item_id| {
            json!({
                "type": "conversation.item.delete",
                "event_id": DROP_REPLY_EVENT_ID,
                "item_id": item_id,
            })
        });
        cancel
            .into_iter()
            .chain(removals)
            .map(|frame| frame.to_string())
            .collect()
    }

    /// Builds mid-call supervision guidance frames for OpenAI Realtime:
    /// optional `session.update` with refreshed instructions, a `system` guidance
    /// item in the active conversation, and optional `response.create` when `speak_now` is set.
    pub fn guidance_frames(guidance: &DuplexGuidance) -> Vec<String> {
        let mut frames = Vec::with_capacity(3);
        if let Some(instructions) = guidance
            .updated_instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            frames.push(
                json!({
                    "type": "session.update",
                    "session": {
                        "type": "realtime",
                        "instructions": instructions,
                    }
                })
                .to_string(),
            );
        }
        frames.push(
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{
                        "type": "input_text",
                        "text": format_supervisor_guidance(&guidance.text),
                    }]
                }
            })
            .to_string(),
        );
        if guidance.speak_now {
            frames.push(Self::response_create_frame(guidance.readback_id));
        }
        frames
    }

    pub fn parse_server_frame(text: &str) -> Option<DuplexEvent> {
        let value: Value = serde_json::from_str(text).ok()?;
        let kind = value.get("type")?.as_str()?;
        match kind {
            "response.created" => {
                let response = value.get("response");
                let conv = response
                    .and_then(|r| r.get("conversation_id"))
                    .or_else(|| response.and_then(|r| r.get("conversation")));
                let readback_id = response
                    .and_then(|r| r.get("metadata"))
                    .and_then(|m| m.get(READBACK_ID_METADATA_KEY))
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                    });
                match conv {
                    Some(Value::Null) => Some(DuplexEvent::OutOfBandResponseStarted),
                    Some(Value::String(id)) if id.eq_ignore_ascii_case("none") => {
                        Some(DuplexEvent::OutOfBandResponseStarted)
                    }
                    Some(Value::String(id)) if !id.is_empty() => {
                        Some(DuplexEvent::InBandResponseStarted { readback_id })
                    }
                    _ => match readback_id {
                        Some(id) => Some(DuplexEvent::InBandResponseStarted {
                            readback_id: Some(id),
                        }),
                        None => Some(DuplexEvent::ResponseStarted),
                    },
                }
            }
            "response.done" => Some(DuplexEvent::ResponseFinished(reply_usage(&value))),
            "response.output_audio.delta" => {
                let encoded = value.get("delta")?.as_str()?;
                let pcm = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()?;
                Some(DuplexEvent::AudioDelta {
                    pcm,
                    sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
                })
            }
            "response.output_audio_transcript.delta" => Some(DuplexEvent::TranscriptDelta {
                role: "assistant".into(),
                text: value.get("delta")?.as_str()?.to_owned(),
            }),
            "response.output_audio_transcript.done" => Some(DuplexEvent::TranscriptFinal {
                role: "assistant".into(),
                text: value.get("transcript")?.as_str()?.to_owned(),
                item_id: None,
            }),
            "conversation.item.input_audio_transcription.completed" => {
                Some(DuplexEvent::TranscriptFinal {
                    role: "user".into(),
                    text: value.get("transcript")?.as_str()?.to_owned(),
                    item_id: value
                        .get("item_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(ToOwned::to_owned),
                })
            }
            // Said, but not understood: nothing more comes for it.
            "conversation.item.input_audio_transcription.failed" => {
                Some(DuplexEvent::TranscriptFinal {
                    role: "user".into(),
                    text: String::new(),
                    item_id: value
                        .get("item_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(ToOwned::to_owned),
                })
            }
            "input_audio_buffer.committed" => {
                let item_id = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())?
                    .to_owned();
                Some(DuplexEvent::UserTurnCommitted { item_id })
            }
            "input_audio_buffer.speech_started" => Some(DuplexEvent::BargeIn),
            "input_audio_buffer.speech_stopped" => Some(DuplexEvent::SpeechStopped),
            "response.output_item.added" => Some(DuplexEvent::ReplyItem {
                item_id: value.get("item")?.get("id")?.as_str()?.to_owned(),
            }),
            "response.function_call_arguments.done" => {
                Some(DuplexEvent::ToolCall(DuplexToolCall {
                    call_id: value.get("call_id")?.as_str()?.to_owned(),
                    name: value.get("name")?.as_str()?.to_owned(),
                    arguments_json: value.get("arguments")?.as_str()?.to_owned(),
                }))
            }
            "error" => {
                let error_obj = value.get("error");
                let code = error_obj
                    .and_then(|err| err.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let message = error_obj
                    .and_then(|err| err.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|msg| !msg.is_empty())
                    .unwrap_or("Live voice reported an error.");
                let dropping = error_obj
                    .and_then(|err| err.get("event_id"))
                    .and_then(Value::as_str)
                    == Some(DROP_REPLY_EVENT_ID);
                if dropping
                    || matches!(
                        code,
                        "response_cancel_not_active" | "conversation_already_has_active_response"
                    )
                {
                    Some(DuplexEvent::RecoverableError {
                        code: code.to_owned(),
                        message: message.to_owned(),
                    })
                } else {
                    let kind = error_obj
                        .and_then(|err| err.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let param = error_obj
                        .and_then(|err| err.get("param"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let log_message = if matches!(code, "invalid_api_key" | "authentication_error")
                        || matches!(kind, "invalid_api_key" | "authentication_error")
                    {
                        "[redacted]".to_owned()
                    } else {
                        sanitize_close_reason(message)
                    };
                    crate::logging::warn_with_fields(
                        "voice.duplex",
                        "live voice service error event",
                        serde_json::json!({
                            "provider": "openai",
                            "error_type": kind,
                            "error_code": code,
                            "error_param": param,
                            "error_message": log_message,
                        }),
                    );
                    Some(DuplexEvent::SessionClosed {
                        reason: Some(openai_error_reason(code, kind, param, message)),
                    })
                }
            }
            _ => None,
        }
    }
}

fn reply_usage(done: &Value) -> ReplyUsage {
    let tokens = |details: &str, kind: &str| {
        done["response"]["usage"][details][kind]
            .as_u64()
            .unwrap_or(0)
    };
    ReplyUsage {
        input_text: tokens("input_token_details", "text_tokens"),
        input_audio: tokens("input_token_details", "audio_tokens"),
        input_cached: tokens("input_token_details", "cached_tokens"),
        output_text: tokens("output_token_details", "text_tokens"),
        output_audio: tokens("output_token_details", "audio_tokens"),
    }
}

/// What the person reads when OpenAI ends a live voice session: the account problems they can fix get a plain
/// sentence that says how, never OpenAI's raw text (an invalid key error quotes part of the key).
fn openai_error_reason(code: &str, kind: &str, param: &str, message: &str) -> String {
    let known = |name: &str| code == name || kind == name;
    if known("insufficient_quota") {
        "Your OpenAI account has no API credit. Add credit at platform.openai.com, or remove the key in Settings → \
         Voice."
            .to_owned()
    } else if known("invalid_api_key") || known("authentication_error") {
        "OpenAI refused the saved API key. Replace it in Settings → Voice.".to_owned()
    } else if known("rate_limit_exceeded") {
        "OpenAI is limiting requests from this account. Try again in a minute.".to_owned()
    } else if known("model_not_found") {
        "This OpenAI account cannot use the live voice model. Check its model access at platform.openai.com."
            .to_owned()
    } else if code != "session_expired"
        && (matches!(
            code,
            "invalid_value"
                | "unknown_parameter"
                | "unsupported_value"
                | "missing_required_parameter"
        ) || (kind == "invalid_request_error" && param.starts_with("session")))
    {
        if param.is_empty() {
            format!("OpenAI rejected a session setting: {message}")
        } else {
            format!("OpenAI rejected a session setting ({param}): {message}")
        }
    } else {
        format!("OpenAI ended the live voice: {message}")
    }
}

pub(crate) fn sanitize_close_reason(raw: &str) -> String {
    let collapsed: String = raw
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(200)
        .collect();
    collapsed.trim().to_owned()
}

pub(crate) fn log_peer_close(
    provider: &str,
    frame: Option<&tokio_tungstenite::tungstenite::protocol::CloseFrame>,
) {
    let close_code = frame.map(|close| u16::from(close.code));
    let close_reason = frame
        .map(|close| sanitize_close_reason(close.reason.as_ref()))
        .filter(|reason| !reason.is_empty());
    crate::logging::warn_with_fields(
        "voice.duplex",
        "live voice connection closed by peer",
        serde_json::json!({
            "provider": provider,
            "close_code": close_code,
            "close_reason": close_reason,
        }),
    );
}

pub enum WriterCommand {
    Text(String),
    TextBatch(Vec<String>),
    Pong(Bytes),
    Close,
}

struct OpenAiRealtimeUplink {
    writer_tx: mpsc::Sender<WriterCommand>,
}

impl OpenAiRealtimeUplink {
    async fn enqueue(&self, command: WriterCommand, message: &str) -> Result<(), DaemonError> {
        self.writer_tx
            .send(command)
            .await
            .map_err(|_| duplex_error("voice_network", message, true))
    }

    async fn send_pong(&self, payload: Bytes) {
        let _ = self.writer_tx.send(WriterCommand::Pong(payload)).await;
    }
}

impl DuplexFrontUplink for OpenAiRealtimeUplink {
    fn send_user_audio<'a>(&'a self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::append_audio_frame(pcm);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not send audio to live voice.",
            )
            .await
        })
    }

    fn send_guidance<'a>(
        &'a self,
        guidance: &'a DuplexGuidance,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frames = OpenAiRealtimeCodec::guidance_frames(guidance);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::TextBatch(frames),
                "Could not send call guidance to live voice.",
            )
            .await
        })
    }

    fn supports_out_of_band(&self) -> bool {
        true
    }

    fn supports_response_metadata(&self) -> bool {
        true
    }

    fn speak_out_of_band<'a>(
        &'a self,
        instructions: &'a str,
    ) -> BoxFuture<'a, Result<bool, DaemonError>> {
        let frame = OpenAiRealtimeCodec::out_of_band_speech_frame(instructions);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not speak handover update on live voice.",
            )
            .await?;
            Ok(true)
        })
    }

    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.send_tool_result_with_readback(call_id, output, None)
    }

    fn send_tool_result_with_readback<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
        readback_id: Option<u64>,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frames =
            OpenAiRealtimeCodec::tool_result_frames_with_readback(call_id, output, readback_id)
                .to_vec();
        Box::pin(async move {
            self.enqueue(
                WriterCommand::TextBatch(frames),
                "Could not send the reply to live voice.",
            )
            .await
        })
    }

    fn send_tool_result_only<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::tool_result_item_frame(call_id, output);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not record the reply on live voice.",
            )
            .await
        })
    }

    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::cancel_response_frame();
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not interrupt live voice.",
            )
            .await
        })
    }

    fn request_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        self.request_response_with_readback(None)
    }

    fn request_response_with_readback<'a>(
        &'a self,
        readback_id: Option<u64>,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::response_create_frame(readback_id);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not ask live voice to answer.",
            )
            .await
        })
    }

    fn drop_reply<'a>(
        &'a self,
        running: bool,
        item_ids: &'a [String],
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frames = OpenAiRealtimeCodec::drop_reply_frames(running, item_ids);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::TextBatch(frames),
                "Could not interrupt live voice.",
            )
            .await
        })
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        Box::pin(async move {
            let _ = self.writer_tx.send(WriterCommand::Close).await;
            Ok(())
        })
    }
}

pub(crate) fn ws_error_class(error: &WsError) -> &'static str {
    match error {
        WsError::ConnectionClosed => "connection_closed",
        WsError::AlreadyClosed => "already_closed",
        WsError::Io(io) => match io.kind() {
            std::io::ErrorKind::ConnectionReset => "io_connection_reset",
            std::io::ErrorKind::ConnectionAborted => "io_connection_aborted",
            std::io::ErrorKind::BrokenPipe => "io_broken_pipe",
            std::io::ErrorKind::UnexpectedEof => "io_unexpected_eof",
            std::io::ErrorKind::TimedOut => "io_timed_out",
            std::io::ErrorKind::NotConnected => "io_not_connected",
            std::io::ErrorKind::NetworkUnreachable => "io_network_unreachable",
            std::io::ErrorKind::HostUnreachable => "io_host_unreachable",
            _ => "io_other",
        },
        WsError::Tls(_) => "tls",
        WsError::Protocol(_) => "protocol",
        WsError::Http(_) => "http",
        WsError::Capacity(_) => "capacity",
        WsError::Utf8 => "utf8",
        _ => "other",
    }
}

async fn send_ws_message(
    write: &mut SplitSink<WebSocket, Message>,
    message: Message,
) -> Result<(), &'static str> {
    match tokio::time::timeout(WRITER_SEND_TIMEOUT, write.send(message)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(ws_error_class(&error)),
        Err(_) => Err("write_timeout"),
    }
}

pub async fn run_writer_loop(
    mut write: SplitSink<WebSocket, Message>,
    mut rx: mpsc::Receiver<WriterCommand>,
) {
    while let Some(command) = rx.recv().await {
        match command {
            WriterCommand::Text(frame) => {
                if let Err(error_kind) =
                    send_ws_message(&mut write, Message::Text(frame.into())).await
                {
                    crate::logging::warn_with_fields(
                        "voice.duplex",
                        "live voice connection write failed",
                        serde_json::json!({ "error_kind": error_kind }),
                    );
                    break;
                }
            }
            WriterCommand::TextBatch(frames) => {
                for frame in frames {
                    if let Err(error_kind) =
                        send_ws_message(&mut write, Message::Text(frame.into())).await
                    {
                        crate::logging::warn_with_fields(
                            "voice.duplex",
                            "live voice connection write failed",
                            serde_json::json!({ "error_kind": error_kind }),
                        );
                        return;
                    }
                }
            }
            WriterCommand::Pong(payload) => {
                if let Err(error_kind) = send_ws_message(&mut write, Message::Pong(payload)).await {
                    crate::logging::warn_with_fields(
                        "voice.duplex",
                        "live voice connection write failed",
                        serde_json::json!({ "error_kind": error_kind }),
                    );
                    break;
                }
            }
            WriterCommand::Close => {
                let _ = tokio::time::timeout(WRITER_SEND_TIMEOUT, write.close()).await;
                break;
            }
        }
    }
}

/// WebSocket transport to OpenAI Realtime using `outbound_dial::connect_websocket`.
pub struct OpenAiRealtimeTransport {
    read: SplitStream<WebSocket>,
    uplink: Arc<OpenAiRealtimeUplink>,
}

impl OpenAiRealtimeTransport {
    pub async fn connect(
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
        Self::connect_to_url(
            OPENAI_REALTIME_URL,
            api_key,
            voice,
            instructions,
            TurnEnd::Certain,
            true,
            None,
        )
        .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn connect_url(
        url: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
        Self::connect_to_url(
            url,
            api_key,
            voice,
            instructions,
            TurnEnd::Certain,
            true,
            None,
        )
        .await
    }

    pub async fn connect_to_url(
        url: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
        turn_end: TurnEnd,
        interrupt_response: bool,
        tool_description: Option<&str>,
    ) -> Result<Self, DaemonError> {
        validate_realtime_url(url)?;
        let key = api_key.trim();
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(duplex_error(
                "voice_bad_key",
                "The speech service API key contains invalid characters. Replace it in Settings → Voice.",
                false,
            ));
        }
        let mut request = url.into_client_request().map_err(|_| {
            duplex_error(
                "voice_duplex_connect_failed",
                "Could not prepare the live voice connection.",
                false,
            )
        })?;
        let auth = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
            duplex_error(
                "voice_bad_key",
                "The speech service API key contains invalid header characters.",
                false,
            )
        })?;
        request.headers_mut().insert("Authorization", auth);
        let (mut ws, _) = connect_duplex_websocket(request, DUPLEX_TCP_USER_TIMEOUT)
            .await
            .map_err(|error| map_connect_error(&error))?;
        ws.send(Message::Text(
            OpenAiRealtimeCodec::session_update_frame_with_options(
                voice,
                instructions,
                turn_end,
                interrupt_response,
                tool_description,
            )
            .into(),
        ))
        .await
        .map_err(|_| {
            duplex_error(
                "voice_network",
                "Live voice closed during setup. Try again.",
                true,
            )
        })?;
        let (write, read) = ws.split();
        let (writer_tx, writer_rx) = mpsc::channel(WRITER_CHANNEL_CAPACITY);
        tokio::spawn(run_writer_loop(write, writer_rx));
        Ok(Self {
            read,
            uplink: Arc::new(OpenAiRealtimeUplink { writer_tx }),
        })
    }
}

impl DuplexFrontTransport for OpenAiRealtimeTransport {
    fn uplink(&self) -> DuplexUplink {
        DuplexUplink::new(Arc::clone(&self.uplink) as Arc<dyn DuplexFrontUplink>)
    }

    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>> {
        Box::pin(async move {
            loop {
                match self.read.next().await {
                    None => {
                        crate::logging::warn_with_fields(
                            "voice.duplex",
                            "live voice connection closed by peer",
                            serde_json::json!({
                                "provider": "openai",
                                "close_code": null,
                                "close_reason": "stream_eof",
                            }),
                        );
                        return Ok(None);
                    }
                    Some(Ok(Message::Text(text))) => {
                        if let Some(event) = OpenAiRealtimeCodec::parse_server_frame(text.as_str())
                        {
                            return Ok(Some(event));
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        self.uplink.send_pong(payload).await;
                    }
                    Some(Ok(Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {
                        continue;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        log_peer_close("openai", frame.as_ref());
                        let reason = frame
                            .map(|close| sanitize_close_reason(close.reason.as_ref()))
                            .filter(|reason| !reason.is_empty());
                        return Ok(Some(DuplexEvent::SessionClosed { reason }));
                    }
                    Some(Err(error)) => {
                        crate::logging::warn_with_fields(
                            "voice.duplex",
                            "live voice connection read failed",
                            serde_json::json!({
                                "provider": "openai",
                                "error_kind": ws_error_class(&error),
                            }),
                        );
                        return Err(duplex_error(
                            "voice_network",
                            "Live voice connection was interrupted.",
                            true,
                        ));
                    }
                }
            }
        })
    }
}

pub fn validate_realtime_url(url: &str) -> Result<(), DaemonError> {
    let parsed = url::Url::parse(url).map_err(|_| {
        duplex_error(
            "voice_duplex_connect_failed",
            "The live voice address is invalid.",
            false,
        )
    })?;
    match parsed.scheme() {
        "wss" => Ok(()),
        "ws" if is_loopback_host(parsed.host()) => Ok(()),
        _ => Err(duplex_error(
            "voice_duplex_connect_failed",
            "Live voice connections must use wss://.",
            false,
        )),
    }
}

fn is_loopback_host(host: Option<url::Host<&str>>) -> bool {
    match host {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
        Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
        None => false,
    }
}

pub fn map_connect_error(error: &WsError) -> DaemonError {
    if let WsError::Http(response) = error {
        if matches!(response.status().as_u16(), 401 | 403) {
            return duplex_error(
                "voice_bad_key",
                "The speech service rejected the API key. Replace it in Settings → Voice.",
                false,
            );
        }
        if response.status().as_u16() == 429 {
            return duplex_error(
                "voice_rate_limited",
                "The speech service refused the call: the account is out of credit or over its rate limit. Check \
                 the account with the provider.",
                false,
            );
        }
    }
    duplex_error(
        "voice_network",
        "Could not connect to live voice. Check your connection and API key.",
        true,
    )
}

pub fn duplex_error(code: &str, message: &str, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice_duplex",
        code: code.to_owned(),
        message: message.to_owned(),
        retryable,
    }
}

#[cfg(test)]
mod ws_error_class_tests {
    use super::ws_error_class;
    use tokio_tungstenite::tungstenite::Error as WsError;

    #[test]
    fn row2432_ws_error_class_returns_sanitized_kinds() {
        assert_eq!(
            ws_error_class(&WsError::ConnectionClosed),
            "connection_closed"
        );
        assert_eq!(ws_error_class(&WsError::AlreadyClosed), "already_closed");
        assert_eq!(
            ws_error_class(&WsError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "secret-free reset",
            ))),
            "io_connection_reset"
        );
        assert_eq!(
            ws_error_class(&WsError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out",
            ))),
            "io_timed_out"
        );
        assert_eq!(
            ws_error_class(&WsError::Io(std::io::Error::new(
                std::io::ErrorKind::NetworkUnreachable,
                "roaming",
            ))),
            "io_network_unreachable"
        );
    }

    #[test]
    fn row2432_minimal_session_setup_omits_optional_tuning_settings() {
        let frame: serde_json::Value =
            serde_json::from_str(&super::OpenAiRealtimeCodec::session_update_frame(
                "marin",
                "Keep replies short.",
                super::TurnEnd::Minimal,
            ))
            .unwrap();
        let session = &frame["session"];
        assert!(session.get("reasoning").is_none());
        assert!(session["audio"]["input"].get("turn_detection").is_none());
        assert!(session["audio"]["input"].get("noise_reduction").is_none());
        assert_eq!(session["audio"]["output"]["voice"], "marin");
    }

    #[test]
    fn row2432_session_expired_invalid_request_is_not_classified_as_setting_refusal() {
        let expired = super::openai_error_reason(
            "session_expired",
            "invalid_request_error",
            "",
            "Your session hit the maximum duration of 60 minutes.",
        );
        assert!(
            !super::super::reconnect::is_setting_refusal(&expired),
            "session_expired must not downgrade to minimal setup: {expired}"
        );

        let generic = super::openai_error_reason(
            "conversation_already_has_active_response",
            "invalid_request_error",
            "",
            "Conversation already has an active response",
        );
        assert!(!super::super::reconnect::is_setting_refusal(&generic));

        let bad_val = super::openai_error_reason(
            "unsupported_value",
            "invalid_request_error",
            "session.audio.input.turn_detection",
            "Unsupported value: semantic_vad",
        );
        assert!(super::super::reconnect::is_setting_refusal(&bad_val));

        let bad_param = super::openai_error_reason(
            "",
            "invalid_request_error",
            "session.turn_detection",
            "Invalid turn_detection",
        );
        assert!(super::super::reconnect::is_setting_refusal(&bad_param));
    }
}
