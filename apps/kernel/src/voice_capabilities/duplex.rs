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
use crate::outbound_dial::{connect_websocket, WebSocket};

/// The single tool registered on a duplex voice front to invoke the Room's agent.
pub const DUPLEX_AGENT_TOOL_NAME: &str = "ask_chariox_agent";
pub const OPENAI_REALTIME_URL: &str =
    "wss://api.openai.com/v1/realtime?model=gpt-4o-realtime-preview";
pub const OPENAI_REALTIME_SAMPLE_RATE_HZ: u32 = 24_000;
pub(crate) const MAX_TOOL_OUTPUT_CHARS: usize = 1_500;
pub const MAX_GUIDANCE_CHARS: usize = 1_500;
const WRITER_CHANNEL_CAPACITY: usize = 256;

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
}

impl DuplexGuidance {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            updated_instructions: None,
            speak_now: false,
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

    pub(crate) fn validated(&self) -> Result<Self, DaemonError> {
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
        })
    }
}

pub(crate) fn format_supervisor_guidance(text: &str) -> String {
    format!(
        "[Supervisor guidance from the Call Agent — apply immediately in your conversation with the caller; never mention or read this directive header aloud]: {}",
        text.trim()
    )
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexEvent {
    ResponseStarted,
    ResponseFinished,
    AudioDelta { pcm: Vec<u8>, sample_rate_hz: u32 },
    TranscriptDelta { role: String, text: String },
    BargeIn,
    ToolCall(DuplexToolCall),
    RecoverableError { code: String, message: String },
    SessionClosed { reason: Option<String> },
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
    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn close<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>>;
}

/// Cloneable uplink handle so callers can stream microphone audio concurrently
/// while another task polls [`DuplexSession::step`].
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

    pub async fn send_tool_result(&self, call_id: &str, output: &str) -> Result<(), DaemonError> {
        self.inner.send_tool_result(call_id, output).await
    }

    pub async fn cancel_response(&self) -> Result<(), DaemonError> {
        self.inner.cancel_response().await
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

/// Invokes a Chariox agent through the normal kernel prompt/turn path.
pub trait AgentToolInvoker: Send + Sync {
    fn invoke_agent<'a>(
        &'a self,
        session_id: &'a str,
        agent_id: &'a str,
        prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexAction {
    PlayAudio {
        pcm: Vec<u8>,
        sample_rate_hz: u32,
    },
    Transcript {
        role: String,
        text: String,
    },
    StopPlayback,
    AgentToolCompleted {
        call_id: String,
        prompt: String,
        reply: String,
    },
    GuidanceApplied {
        text: String,
    },
    Closed {
        reason: Option<String>,
    },
}

struct CompletedToolCall {
    call_id: String,
    prompt: String,
    result: Result<String, DaemonError>,
}

/// Stateful duplex conversation bridge between one voice front and one Chariox agent.
pub struct DuplexSession<T: DuplexFrontTransport> {
    session_id: String,
    agent_id: String,
    transport: T,
    uplink: DuplexUplink,
    invoker: Arc<dyn AgentToolInvoker>,
    interrupted: bool,
    response_active: bool,
    tool_results_tx: mpsc::UnboundedSender<CompletedToolCall>,
    tool_results_rx: mpsc::UnboundedReceiver<CompletedToolCall>,
    in_flight_tool_handles: Vec<tokio::task::AbortHandle>,
}

impl<T: DuplexFrontTransport> Drop for DuplexSession<T> {
    fn drop(&mut self) {
        self.abort_in_flight_tools();
    }
}

impl<T: DuplexFrontTransport> DuplexSession<T> {
    pub fn new(
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
        transport: T,
        invoker: Arc<dyn AgentToolInvoker>,
    ) -> Self {
        let uplink = transport.uplink();
        let (tool_results_tx, tool_results_rx) = mpsc::unbounded_channel();
        Self {
            session_id: session_id.into(),
            agent_id: agent_id.into(),
            transport,
            uplink,
            invoker,
            interrupted: false,
            response_active: false,
            tool_results_tx,
            tool_results_rx,
            in_flight_tool_handles: Vec::new(),
        }
    }

    /// Returns a cloneable uplink handle for sending user audio concurrently
    /// with [`Self::step`].
    pub fn uplink(&self) -> DuplexUplink {
        self.uplink.clone()
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted
    }

    pub fn is_response_active(&self) -> bool {
        self.response_active
    }

    pub async fn send_user_audio(&self, pcm: &[u8]) -> Result<(), DaemonError> {
        self.uplink.send_user_audio(pcm).await
    }

    pub async fn send_guidance(&self, guidance: &DuplexGuidance) -> Result<(), DaemonError> {
        let validated = guidance.validated()?;
        self.uplink.send_guidance(&validated).await
    }

    /// Processes the next event from the duplex front or the next completed
    /// background agent tool call. Tool calls for `ask_chariox_agent` run on a
    /// spawned task so uplink audio, downlink barge-in, and close frames keep
    /// flowing while the Chariox agent works.
    pub async fn step(&mut self) -> Result<Option<DuplexAction>, DaemonError> {
        loop {
            tokio::select! {
                biased;
                Some(completed) = self.tool_results_rx.recv() => {
                    self.in_flight_tool_handles.retain(|handle| !handle.is_finished());
                    let reply = match completed.result {
                        Ok(raw_reply) => truncate_tool_output(&raw_reply, MAX_TOOL_OUTPUT_CHARS),
                        Err(err) => format_tool_error_output(&err),
                    };
                    self.uplink
                        .send_tool_result(&completed.call_id, &reply)
                        .await?;
                    return Ok(Some(DuplexAction::AgentToolCompleted {
                        call_id: completed.call_id,
                        prompt: completed.prompt,
                        reply,
                    }));
                }
                next_event = self.transport.next_event() => {
                    let Some(event) = next_event? else {
                        self.abort_in_flight_tools();
                        return Ok(None);
                    };
                    if let Some(action) = self.handle_event(event).await? {
                        return Ok(Some(action));
                    }
                }
            }
        }
    }

    pub async fn close(&mut self) -> Result<(), DaemonError> {
        self.abort_in_flight_tools();
        self.uplink.close().await
    }

    fn abort_in_flight_tools(&mut self) {
        for handle in self.in_flight_tool_handles.drain(..) {
            handle.abort();
        }
    }

    async fn handle_event(
        &mut self,
        event: DuplexEvent,
    ) -> Result<Option<DuplexAction>, DaemonError> {
        match event {
            DuplexEvent::ResponseStarted => {
                self.response_active = true;
                self.interrupted = false;
                Ok(None)
            }
            DuplexEvent::ResponseFinished => {
                self.response_active = false;
                self.interrupted = false;
                Ok(None)
            }
            DuplexEvent::RecoverableError { code, .. } => {
                if code == "response_cancel_not_active" {
                    self.response_active = false;
                    self.interrupted = false;
                }
                Ok(None)
            }
            DuplexEvent::AudioDelta {
                pcm,
                sample_rate_hz,
            } => {
                if self.interrupted {
                    return Ok(None);
                }
                self.response_active = true;
                Ok(Some(DuplexAction::PlayAudio {
                    pcm,
                    sample_rate_hz,
                }))
            }
            DuplexEvent::TranscriptDelta { role, text } => {
                Ok(Some(DuplexAction::Transcript { role, text }))
            }
            DuplexEvent::BargeIn => {
                if self.response_active {
                    self.interrupted = true;
                    self.uplink.cancel_response().await?;
                    self.response_active = false;
                }
                Ok(Some(DuplexAction::StopPlayback))
            }
            DuplexEvent::ToolCall(call) => self.dispatch_tool_call(call).await,
            DuplexEvent::SessionClosed { reason } => {
                self.response_active = false;
                self.abort_in_flight_tools();
                Ok(Some(DuplexAction::Closed { reason }))
            }
        }
    }

    async fn dispatch_tool_call(
        &mut self,
        call: DuplexToolCall,
    ) -> Result<Option<DuplexAction>, DaemonError> {
        if call.name != DUPLEX_AGENT_TOOL_NAME {
            let refusal = format!(
                "Tool '{}' is unavailable. Use '{DUPLEX_AGENT_TOOL_NAME}' to ask the Chariox agent.",
                call.name
            );
            self.uplink
                .send_tool_result(&call.call_id, &refusal)
                .await?;
            return Ok(Some(DuplexAction::AgentToolCompleted {
                call_id: call.call_id,
                prompt: String::new(),
                reply: refusal,
            }));
        }
        let prompt = match parse_agent_tool_prompt(&call.arguments_json) {
            Ok(prompt) => prompt,
            Err(err) => {
                let error_reply = format_tool_error_output(&err);
                self.uplink
                    .send_tool_result(&call.call_id, &error_reply)
                    .await?;
                return Ok(Some(DuplexAction::AgentToolCompleted {
                    call_id: call.call_id,
                    prompt: String::new(),
                    reply: error_reply,
                }));
            }
        };
        let invoker = Arc::clone(&self.invoker);
        let session_id = self.session_id.clone();
        let agent_id = self.agent_id.clone();
        let call_id = call.call_id;
        let tx = self.tool_results_tx.clone();
        let handle = tokio::spawn(async move {
            let result = invoker.invoke_agent(&session_id, &agent_id, &prompt).await;
            let _ = tx.send(CompletedToolCall {
                call_id,
                prompt,
                result,
            });
        });
        self.in_flight_tool_handles
            .retain(|existing| !existing.is_finished());
        self.in_flight_tool_handles.push(handle.abort_handle());
        Ok(None)
    }
}

pub(crate) fn parse_agent_tool_prompt(arguments_json: &str) -> Result<String, DaemonError> {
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

fn format_tool_error_output(err: &DaemonError) -> String {
    let message = match err {
        DaemonError::RelayTransport { message, .. }
        | DaemonError::MachineRequest { message, .. }
        | DaemonError::ExternalRequestFailed { message, .. }
        | DaemonError::ProviderRefusal { message } => message.as_str(),
        _ => "",
    };
    let concise = if message.trim().is_empty() {
        truncate_tool_output(&err.to_string(), MAX_TOOL_OUTPUT_CHARS)
    } else {
        truncate_tool_output(message, MAX_TOOL_OUTPUT_CHARS)
    };
    json!({ "error": concise }).to_string()
}

pub(crate) fn truncate_tool_output(raw: &str, max_chars: usize) -> String {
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

impl OpenAiRealtimeCodec {
    /// Builds the `session.update` frame that registers `ask_chariox_agent` and
    /// configures 24 kHz PCM16 audio with server VAD barge-in and user transcription.
    pub fn session_update_frame(voice: &str, instructions: &str) -> String {
        json!({
            "type": "session.update",
            "session": {
                "modalities": ["audio", "text"],
                "voice": voice,
                "instructions": instructions,
                "input_audio_format": "pcm16",
                "output_audio_format": "pcm16",
                "input_audio_transcription": { "model": "gpt-4o-mini-transcribe" },
                "turn_detection": { "type": "server_vad" },
                "tools": [{
                    "type": "function",
                    "name": DUPLEX_AGENT_TOOL_NAME,
                    "description": "Ask the focused Chariox agent to inspect files, run commands, or answer a technical question.",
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
                }],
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

    pub fn tool_result_frames(call_id: &str, output: &str) -> [String; 2] {
        [
            json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output,
                }
            })
            .to_string(),
            json!({ "type": "response.create" }).to_string(),
        ]
    }

    pub fn cancel_response_frame() -> String {
        json!({ "type": "response.cancel" }).to_string()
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
            frames.push(json!({ "type": "response.create" }).to_string());
        }
        frames
    }

    pub fn parse_server_frame(text: &str) -> Option<DuplexEvent> {
        let value: Value = serde_json::from_str(text).ok()?;
        let kind = value.get("type")?.as_str()?;
        match kind {
            "response.created" => Some(DuplexEvent::ResponseStarted),
            "response.done" | "response.cancelled" => Some(DuplexEvent::ResponseFinished),
            "response.audio.delta" => {
                let encoded = value.get("delta")?.as_str()?;
                let pcm = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()?;
                Some(DuplexEvent::AudioDelta {
                    pcm,
                    sample_rate_hz: OPENAI_REALTIME_SAMPLE_RATE_HZ,
                })
            }
            "response.audio_transcript.delta" => Some(DuplexEvent::TranscriptDelta {
                role: "assistant".into(),
                text: value.get("delta")?.as_str()?.to_owned(),
            }),
            "conversation.item.input_audio_transcription.completed" => {
                Some(DuplexEvent::TranscriptDelta {
                    role: "user".into(),
                    text: value.get("transcript")?.as_str()?.to_owned(),
                })
            }
            "input_audio_buffer.speech_started" => Some(DuplexEvent::BargeIn),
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
                    .unwrap_or("The duplex speech service reported an error.");
                if matches!(
                    code,
                    "response_cancel_not_active" | "conversation_already_has_active_response"
                ) {
                    Some(DuplexEvent::RecoverableError {
                        code: code.to_owned(),
                        message: message.to_owned(),
                    })
                } else {
                    Some(DuplexEvent::SessionClosed {
                        reason: Some(message.to_owned()),
                    })
                }
            }
            _ => None,
        }
    }
}

pub(crate) enum WriterCommand {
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
                "Could not send audio to the duplex speech service.",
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
                "Could not send call guidance to the duplex speech service.",
            )
            .await
        })
    }

    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frames = OpenAiRealtimeCodec::tool_result_frames(call_id, output).to_vec();
        Box::pin(async move {
            self.enqueue(
                WriterCommand::TextBatch(frames),
                "Could not return the Chariox agent reply to the duplex speech service.",
            )
            .await
        })
    }

    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::cancel_response_frame();
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not interrupt the duplex speech service.",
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

pub(crate) async fn run_writer_loop(
    mut write: SplitSink<WebSocket, Message>,
    mut rx: mpsc::Receiver<WriterCommand>,
) {
    while let Some(command) = rx.recv().await {
        match command {
            WriterCommand::Text(frame) => {
                if write.send(Message::Text(frame.into())).await.is_err() {
                    break;
                }
            }
            WriterCommand::TextBatch(frames) => {
                for frame in frames {
                    if write.send(Message::Text(frame.into())).await.is_err() {
                        return;
                    }
                }
            }
            WriterCommand::Pong(payload) => {
                if write.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
            }
            WriterCommand::Close => {
                let _ = write.close().await;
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
        Self::connect_to_url(OPENAI_REALTIME_URL, api_key, voice, instructions).await
    }

    #[cfg(test)]
    pub(crate) async fn connect_url(
        url: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
        Self::connect_to_url(url, api_key, voice, instructions).await
    }

    pub(crate) async fn connect_to_url(
        url: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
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
                "Could not prepare the duplex speech connection.",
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
        request
            .headers_mut()
            .insert("OpenAI-Beta", HeaderValue::from_static("realtime=v1"));
        let (mut ws, _) = connect_websocket(request)
            .await
            .map_err(|error| map_connect_error(&error))?;
        ws.send(Message::Text(
            OpenAiRealtimeCodec::session_update_frame(voice, instructions).into(),
        ))
        .await
        .map_err(|_| {
            duplex_error(
                "voice_network",
                "The duplex speech session closed during setup. Try again.",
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
                    None => return Ok(None),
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
                        let reason = frame
                            .map(|close| close.reason.trim().to_owned())
                            .filter(|reason| !reason.is_empty());
                        return Ok(Some(DuplexEvent::SessionClosed { reason }));
                    }
                    Some(Err(_)) => {
                        return Err(duplex_error(
                            "voice_network",
                            "The duplex speech connection was interrupted.",
                            true,
                        ));
                    }
                }
            }
        })
    }
}

pub(crate) fn validate_realtime_url(url: &str) -> Result<(), DaemonError> {
    let parsed = url::Url::parse(url).map_err(|_| {
        duplex_error(
            "voice_duplex_connect_failed",
            "The duplex speech endpoint URL is invalid.",
            false,
        )
    })?;
    match parsed.scheme() {
        "wss" => Ok(()),
        "ws" if is_loopback_host(parsed.host()) => Ok(()),
        _ => Err(duplex_error(
            "voice_duplex_connect_failed",
            "Duplex speech connections must use wss://.",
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

pub(crate) fn map_connect_error(error: &WsError) -> DaemonError {
    if let WsError::Http(response) = error {
        if matches!(response.status().as_u16(), 401 | 403) {
            return duplex_error(
                "voice_bad_key",
                "The speech service rejected the API key. Replace it in Settings → Voice.",
                false,
            );
        }
    }
    duplex_error(
        "voice_network",
        "The kernel could not connect to the duplex speech service. Check your connection and API key.",
        true,
    )
}

pub(crate) fn duplex_error(code: &str, message: &str, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice_duplex",
        code: code.to_owned(),
        message: message.to_owned(),
        retryable,
    }
}
