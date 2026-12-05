//! Duplex voice front that invokes a Room's Chariox agent as a tool.
//!
//! Connects to realtime speech endpoints directly over WebSocket (zero provider
//! SDKs). The Chariox agent itself still runs exclusively through its official
//! provider harness via the normal kernel prompt path.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};

use crate::error::DaemonError;
use crate::outbound_dial::{connect_websocket, WebSocket};

/// The single tool registered on a duplex voice front to invoke the Room's agent.
pub const DUPLEX_AGENT_TOOL_NAME: &str = "ask_chariox_agent";
pub const OPENAI_REALTIME_URL: &str =
    "wss://api.openai.com/v1/realtime?model=gpt-4o-realtime-preview";
pub const OPENAI_REALTIME_SAMPLE_RATE_HZ: u32 = 24_000;
pub(crate) const MAX_TOOL_OUTPUT_CHARS: usize = 1_500;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplexToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplexEvent {
    AudioDelta { pcm: Vec<u8>, sample_rate_hz: u32 },
    TranscriptDelta { role: String, text: String },
    BargeIn,
    ToolCall(DuplexToolCall),
    SessionClosed { reason: Option<String> },
}

/// Transport connecting the kernel to a duplex speech endpoint.
pub trait DuplexFrontTransport: Send {
    fn send_user_audio<'a>(&'a mut self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn send_tool_result<'a>(
        &'a mut self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn cancel_response<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>>;
    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>>;
    fn close<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>>;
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
    Closed {
        reason: Option<String>,
    },
}

/// Stateful duplex conversation bridge between one voice front and one Chariox agent.
pub struct DuplexSession<T: DuplexFrontTransport> {
    session_id: String,
    agent_id: String,
    transport: T,
    invoker: Arc<dyn AgentToolInvoker>,
    interrupted: bool,
}

impl<T: DuplexFrontTransport> DuplexSession<T> {
    pub fn new(
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
        transport: T,
        invoker: Arc<dyn AgentToolInvoker>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            agent_id: agent_id.into(),
            transport,
            invoker,
            interrupted: false,
        }
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted
    }

    pub async fn send_user_audio(&mut self, pcm: &[u8]) -> Result<(), DaemonError> {
        self.transport.send_user_audio(pcm).await
    }

    /// Processes the next event from the duplex front. Tool calls for
    /// `ask_chariox_agent` run through the normal kernel agent invoker and return
    /// their concise result to the speech front.
    pub async fn step(&mut self) -> Result<Option<DuplexAction>, DaemonError> {
        let Some(event) = self.transport.next_event().await? else {
            return Ok(None);
        };
        match event {
            DuplexEvent::AudioDelta {
                pcm,
                sample_rate_hz,
            } => {
                self.interrupted = false;
                Ok(Some(DuplexAction::PlayAudio {
                    pcm,
                    sample_rate_hz,
                }))
            }
            DuplexEvent::TranscriptDelta { role, text } => {
                Ok(Some(DuplexAction::Transcript { role, text }))
            }
            DuplexEvent::BargeIn => {
                self.interrupted = true;
                self.transport.cancel_response().await?;
                Ok(Some(DuplexAction::StopPlayback))
            }
            DuplexEvent::ToolCall(call) => self.handle_tool_call(call).await.map(Some),
            DuplexEvent::SessionClosed { reason } => Ok(Some(DuplexAction::Closed { reason })),
        }
    }

    pub async fn close(&mut self) -> Result<(), DaemonError> {
        self.transport.close().await
    }

    async fn handle_tool_call(
        &mut self,
        call: DuplexToolCall,
    ) -> Result<DuplexAction, DaemonError> {
        if call.name != DUPLEX_AGENT_TOOL_NAME {
            let refusal = format!(
                "Tool '{}' is unavailable. Use '{DUPLEX_AGENT_TOOL_NAME}' to ask the Chariox agent.",
                call.name
            );
            self.transport
                .send_tool_result(&call.call_id, &refusal)
                .await?;
            return Ok(DuplexAction::AgentToolCompleted {
                call_id: call.call_id,
                prompt: String::new(),
                reply: refusal,
            });
        }
        let prompt = parse_agent_tool_prompt(&call.arguments_json)?;
        let raw_reply = self
            .invoker
            .invoke_agent(&self.session_id, &self.agent_id, &prompt)
            .await?;
        let concise = truncate_tool_output(&raw_reply, MAX_TOOL_OUTPUT_CHARS);
        self.transport
            .send_tool_result(&call.call_id, &concise)
            .await?;
        Ok(DuplexAction::AgentToolCompleted {
            call_id: call.call_id,
            prompt,
            reply: concise,
        })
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
    /// configures 24 kHz PCM16 audio with server VAD barge-in.
    pub fn session_update_frame(voice: &str, instructions: &str) -> String {
        json!({
            "type": "session.update",
            "session": {
                "modalities": ["audio", "text"],
                "voice": voice,
                "instructions": instructions,
                "input_audio_format": "pcm16",
                "output_audio_format": "pcm16",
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

    pub fn parse_server_frame(text: &str) -> Option<DuplexEvent> {
        let value: Value = serde_json::from_str(text).ok()?;
        let kind = value.get("type")?.as_str()?;
        match kind {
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
            "error" => Some(DuplexEvent::SessionClosed {
                reason: Some("The duplex speech service reported an error.".into()),
            }),
            _ => None,
        }
    }
}

/// WebSocket transport to OpenAI Realtime using `outbound_dial::connect_websocket`.
pub struct OpenAiRealtimeTransport {
    ws: WebSocket,
}

impl OpenAiRealtimeTransport {
    pub async fn connect(
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
        Self::connect_url(OPENAI_REALTIME_URL, api_key, voice, instructions).await
    }

    pub(crate) async fn connect_url(
        url: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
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
        let (mut ws, _) = connect_websocket(request).await.map_err(|_| {
            duplex_error(
                "voice_network",
                "The kernel could not connect to the duplex speech service. Check your connection and API key.",
                true,
            )
        })?;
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
        Ok(Self { ws })
    }
}

impl DuplexFrontTransport for OpenAiRealtimeTransport {
    fn send_user_audio<'a>(&'a mut self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::append_audio_frame(pcm);
        Box::pin(async move {
            self.ws
                .send(Message::Text(frame.into()))
                .await
                .map_err(|_| {
                    duplex_error(
                        "voice_network",
                        "Could not send audio to the duplex speech service.",
                        true,
                    )
                })
        })
    }

    fn send_tool_result<'a>(
        &'a mut self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frames = OpenAiRealtimeCodec::tool_result_frames(call_id, output);
        Box::pin(async move {
            for frame in frames {
                self.ws
                    .send(Message::Text(frame.into()))
                    .await
                    .map_err(|_| {
                        duplex_error(
                            "voice_network",
                            "Could not return the Chariox agent reply to the duplex speech service.",
                            true,
                        )
                    })?;
            }
            Ok(())
        })
    }

    fn cancel_response<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = OpenAiRealtimeCodec::cancel_response_frame();
        Box::pin(async move {
            self.ws
                .send(Message::Text(frame.into()))
                .await
                .map_err(|_| {
                    duplex_error(
                        "voice_network",
                        "Could not interrupt the duplex speech service.",
                        true,
                    )
                })
        })
    }

    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>> {
        Box::pin(async move {
            loop {
                match self.ws.next().await {
                    None => return Ok(None),
                    Some(Ok(Message::Text(text))) => {
                        if let Some(event) = OpenAiRealtimeCodec::parse_server_frame(text.as_str())
                        {
                            return Ok(Some(event));
                        }
                    }
                    Some(Ok(Message::Close(_))) => {
                        return Ok(Some(DuplexEvent::SessionClosed { reason: None }));
                    }
                    Some(Ok(_)) => continue,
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

    fn close<'a>(&'a mut self) -> BoxFuture<'a, Result<(), DaemonError>> {
        Box::pin(async move {
            let _ = self.ws.close(None).await;
            Ok(())
        })
    }
}

pub(crate) fn duplex_error(code: &str, message: &str, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "voice_duplex",
        code: code.to_owned(),
        message: message.to_owned(),
        retryable,
    }
}
