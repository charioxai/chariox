// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Official Google Gemini Live (`BidiGenerateContent`) WebSocket codec and transport.
//!
//! Uses direct WebSocket JSON frames via `outbound_dial::connect_websocket` (zero
//! provider SDKs) and passes the API key in the `x-goog-api-key` header rather
//! than the URL query string so credentials never appear in URLs or logs.
use std::collections::VecDeque;
use std::sync::Arc;

use base64::Engine as _;
use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, Bytes, Message,
};

use super::duplex::{
    duplex_error, format_supervisor_guidance, map_connect_error, run_writer_loop,
    validate_realtime_url, BoxFuture, DuplexEvent, DuplexFrontTransport, DuplexFrontUplink,
    DuplexGuidance, DuplexToolCall, DuplexUplink, ReplyUsage, WriterCommand,
    DUPLEX_AGENT_TOOL_NAME, DUPLEX_TCP_USER_TIMEOUT,
};
use crate::error::DaemonError;
use crate::outbound_dial::{connect_duplex_websocket, WebSocket};

pub const GEMINI_LIVE_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const GEMINI_LIVE_DEFAULT_MODEL: &str = "models/gemini-2.5-flash-native-audio-preview-12-2025";
pub const GEMINI_LIVE_DEFAULT_VOICE: &str = "Puck";
pub const GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ: u32 = 16_000;
pub const GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ: u32 = 24_000;
/// Disable internal thinking tokens on Gemini Live phone calls so first-audio latency stays low
/// while the supervising Call Agent handles deep reasoning via `ask_chariox_agent`.
pub const GEMINI_LIVE_THINKING_BUDGET: u32 = 0;
/// High end-of-speech sensitivity with a 350 ms silence hold for snappy conversational turns.
pub const GEMINI_LIVE_VAD_END_SENSITIVITY: &str = "END_SENSITIVITY_HIGH";
pub const GEMINI_LIVE_VAD_SILENCE_MS: u32 = 350;

const WRITER_CHANNEL_CAPACITY: usize = 256;

/// Pure JSON wire codec for Gemini Live `BidiGenerateContent` WebSocket frames.
pub struct GeminiLiveCodec;

impl GeminiLiveCodec {
    /// Default Calls tool description for Gemini Live; Talk overrides this via `tool_description`.
    pub const DEFAULT_GEMINI_AGENT_TOOL_DESCRIPTION: &str =
        "Ask the supervising Chariox agent to inspect files, run commands, check context, or make a decision.";

    /// Builds the initial `setup` frame configuring audio output, voice,
    /// system instructions, transcriptions, and the `ask_chariox_agent` tool.
    pub fn setup_frame(model: &str, voice: &str, instructions: &str) -> String {
        Self::setup_frame_with_options(model, voice, instructions, true, None)
    }

    pub fn setup_frame_with_options(
        model: &str,
        voice: &str,
        instructions: &str,
        interrupt_response: bool,
        tool_description: Option<&str>,
    ) -> String {
        let description = tool_description
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(Self::DEFAULT_GEMINI_AGENT_TOOL_DESCRIPTION);
        let realtime_input_config = if interrupt_response {
            json!({
                "automaticActivityDetection": {
                    "endOfSpeechSensitivity": GEMINI_LIVE_VAD_END_SENSITIVITY,
                    "silenceDurationMs": GEMINI_LIVE_VAD_SILENCE_MS,
                }
            })
        } else {
            json!({
                "activityHandling": "NO_INTERRUPTION",
                "automaticActivityDetection": {
                    "endOfSpeechSensitivity": GEMINI_LIVE_VAD_END_SENSITIVITY,
                    "silenceDurationMs": GEMINI_LIVE_VAD_SILENCE_MS,
                }
            })
        };
        json!({
            "setup": {
                "model": model,
                "generationConfig": {
                    "responseModalities": ["AUDIO"],
                    "thinkingConfig": {
                        "thinkingBudget": GEMINI_LIVE_THINKING_BUDGET,
                    },
                    "speechConfig": {
                        "voiceConfig": {
                            "prebuiltVoiceConfig": {
                                "voiceName": voice,
                            }
                        }
                    }
                },
                "realtimeInputConfig": realtime_input_config,
                "systemInstruction": {
                    "parts": [{ "text": instructions }]
                },
                "inputAudioTranscription": {},
                "outputAudioTranscription": {},
                "tools": [{
                    "functionDeclarations": [{
                        "name": DUPLEX_AGENT_TOOL_NAME,
                        "description": description,
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "prompt": {
                                    "type": "STRING",
                                    "description": "Clear instruction or question for the Chariox agent."
                                }
                            },
                            "required": ["prompt"]
                        }
                    }]
                }]
            }
        })
        .to_string()
    }

    pub fn append_audio_frame(pcm_16khz: &[u8]) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(pcm_16khz);
        json!({
            "realtimeInput": {
                "audio": {
                    "mimeType": format!("audio/pcm;rate={GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ}"),
                    "data": encoded,
                }
            }
        })
        .to_string()
    }

    pub fn guidance_frame(guidance: &DuplexGuidance) -> String {
        let mut text = format_supervisor_guidance(&guidance.text);
        if let Some(updated) = guidance
            .updated_instructions
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            text.push_str("\nUpdated call instructions: ");
            text.push_str(updated);
        }
        json!({
            "clientContent": {
                "turns": [{
                    "role": "user",
                    "parts": [{ "text": text }]
                }],
                "turnComplete": guidance.speak_now,
            }
        })
        .to_string()
    }

    pub fn tool_result_frame(call_id: &str, name: &str, output: &str) -> String {
        json!({
            "toolResponse": {
                "functionResponses": [{
                    "id": call_id,
                    "name": name,
                    "response": {
                        "result": output,
                    }
                }]
            }
        })
        .to_string()
    }

    /// Parses one Gemini Live server JSON frame into zero or more [`DuplexEvent`]s.
    ///
    /// Every frame carrying model output yields a `ResponseStarted`;
    /// [`GeminiTurnTracker`] keeps only the first one of each turn.
    pub fn parse_server_frame(text: &str) -> Vec<DuplexEvent> {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Vec::new();
        };
        let mut events = Vec::new();

        if let Some(error_obj) = value.get("error") {
            let message = error_obj
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|msg| !msg.is_empty())
                .unwrap_or("The Gemini Live speech service reported an error.");
            events.push(DuplexEvent::SessionClosed {
                reason: Some(message.to_owned()),
            });
            return events;
        }

        if let Some(go_away) = value.get("goAway") {
            let time_left = go_away
                .get("timeLeft")
                .and_then(Value::as_str)
                .unwrap_or("soon");
            events.push(DuplexEvent::SessionClosed {
                reason: Some(format!(
                    "Gemini Live session closing ({time_left}); reconnect to continue."
                )),
            });
            return events;
        }

        if let Some(tool_call) = value.get("toolCall") {
            if let Some(calls) = tool_call.get("functionCalls").and_then(Value::as_array) {
                for call in calls {
                    let Some(name) = call.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let call_id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_owned();
                    let arguments_json = call
                        .get("args")
                        .map(|args| args.to_string())
                        .unwrap_or_else(|| "{}".to_owned());
                    events.push(DuplexEvent::ToolCall(DuplexToolCall {
                        call_id,
                        name: name.to_owned(),
                        arguments_json,
                    }));
                }
            }
        }

        if let Some(content) = value.get("serverContent") {
            if content
                .get("interrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                events.push(DuplexEvent::BargeIn);
            }

            if let Some(input_text) = content
                .get("inputTranscription")
                .and_then(|node| node.get("text"))
                .and_then(Value::as_str)
                .map(without_sound_markers)
                .filter(|text| !text.is_empty())
            {
                events.push(DuplexEvent::TranscriptDelta {
                    role: "user".to_owned(),
                    text: input_text,
                });
            }

            let output_text = content
                .get("outputTranscription")
                .and_then(|node| node.get("text"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty());
            let model_parts = content
                .get("modelTurn")
                .and_then(|turn| turn.get("parts"))
                .and_then(Value::as_array);
            let generation_complete = content
                .get("generationComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if output_text.is_some() || model_parts.is_some() || generation_complete {
                events.push(DuplexEvent::ResponseStarted);
            }

            if let Some(output_text) = output_text {
                events.push(DuplexEvent::TranscriptDelta {
                    role: "assistant".to_owned(),
                    text: output_text.to_owned(),
                });
            }

            if let Some(parts) = model_parts {
                for part in parts {
                    if let Some(inline) = part.get("inlineData") {
                        let mime = inline
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("audio/pcm");
                        if !mime.to_ascii_lowercase().starts_with("audio/pcm") {
                            continue;
                        }
                        if let Some(encoded) = inline.get("data").and_then(Value::as_str) {
                            if let Ok(pcm) =
                                base64::engine::general_purpose::STANDARD.decode(encoded)
                            {
                                let sample_rate_hz = parse_pcm_sample_rate(mime)
                                    .unwrap_or(GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ);
                                events.push(DuplexEvent::AudioDelta {
                                    pcm,
                                    sample_rate_hz,
                                });
                            }
                        }
                    }
                }
            }

            if content
                .get("turnComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                events.push(DuplexEvent::ResponseFinished(ReplyUsage::default()));
            }
        }

        events
    }
}

/// Gemini Live has no response-start event, so the first model output of a turn
/// opens the response; the turn ends at `turnComplete` or when the caller interrupts.
#[derive(Debug, Default)]
pub struct GeminiTurnTracker {
    response_open: bool,
}

impl GeminiTurnTracker {
    pub fn track(&mut self, events: Vec<DuplexEvent>) -> impl Iterator<Item = DuplexEvent> + '_ {
        events.into_iter().filter(move |event| match event {
            DuplexEvent::ResponseStarted => !std::mem::replace(&mut self.response_open, true),
            DuplexEvent::ResponseFinished(_) | DuplexEvent::BargeIn => {
                self.response_open = false;
                true
            }
            _ => true,
        })
    }
}

/// The caller's words without the markers Gemini writes for sounds that are no words, such as `<noise>`: nobody said them.
fn without_sound_markers(text: &str) -> String {
    let mut words = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let (before, from) = rest.split_at(start);
        words.push_str(before);
        let marker = from[1..]
            .find('>')
            .map(|end| &from[1..=end])
            .filter(|name| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '-' | ' ' | '/'))
            });
        match marker {
            Some(name) => rest = &from[name.len() + 2..],
            None => {
                words.push('<');
                rest = &from[1..];
            }
        }
    }
    words.push_str(rest);
    words
}

fn parse_pcm_sample_rate(mime: &str) -> Option<u32> {
    for part in mime.split(';').skip(1) {
        let trimmed = part.trim();
        if let Some(rate) = trimmed.strip_prefix("rate=") {
            if let Ok(parsed) = rate.trim().parse::<u32>() {
                if parsed > 0 {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

struct GeminiLiveUplink {
    writer_tx: mpsc::Sender<WriterCommand>,
}

impl GeminiLiveUplink {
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

impl DuplexFrontUplink for GeminiLiveUplink {
    fn input_sample_rate_hz(&self) -> u32 {
        GEMINI_LIVE_INPUT_SAMPLE_RATE_HZ
    }

    fn send_user_audio<'a>(&'a self, pcm: &'a [u8]) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = GeminiLiveCodec::append_audio_frame(pcm);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not send audio to Gemini Live.",
            )
            .await
        })
    }

    fn send_guidance<'a>(
        &'a self,
        guidance: &'a DuplexGuidance,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = GeminiLiveCodec::guidance_frame(guidance);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not send call guidance to Gemini Live.",
            )
            .await
        })
    }

    fn send_tool_result<'a>(
        &'a self,
        call_id: &'a str,
        output: &'a str,
    ) -> BoxFuture<'a, Result<(), DaemonError>> {
        let frame = GeminiLiveCodec::tool_result_frame(call_id, DUPLEX_AGENT_TOOL_NAME, output);
        Box::pin(async move {
            self.enqueue(
                WriterCommand::Text(frame),
                "Could not return the Chariox agent reply to Gemini Live.",
            )
            .await
        })
    }

    fn cancel_response<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        // Gemini cancels its own reply when it hears the caller (`serverContent.interrupted`).
        Box::pin(async { Ok(()) })
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, Result<(), DaemonError>> {
        Box::pin(async move {
            let _ = self.writer_tx.send(WriterCommand::Close).await;
            Ok(())
        })
    }
}

/// WebSocket transport to Google Gemini Live using `outbound_dial::connect_websocket`.
pub struct GeminiLiveTransport {
    read: SplitStream<WebSocket>,
    uplink: Arc<GeminiLiveUplink>,
    pending_events: VecDeque<DuplexEvent>,
    turn: GeminiTurnTracker,
}

impl GeminiLiveTransport {
    pub async fn connect(
        api_key: &str,
        voice: &str,
        instructions: &str,
    ) -> Result<Self, DaemonError> {
        Self::connect_to_url(
            GEMINI_LIVE_URL,
            GEMINI_LIVE_DEFAULT_MODEL,
            api_key,
            voice,
            instructions,
            true,
            None,
        )
        .await
    }

    pub async fn connect_to_url(
        url: &str,
        model: &str,
        api_key: &str,
        voice: &str,
        instructions: &str,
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
                "Could not prepare the Gemini Live speech connection.",
                false,
            )
        })?;
        let auth = HeaderValue::from_str(key).map_err(|_| {
            duplex_error(
                "voice_bad_key",
                "The speech service API key contains invalid header characters.",
                false,
            )
        })?;
        request.headers_mut().insert("x-goog-api-key", auth);

        let (mut ws, _) = connect_duplex_websocket(request, DUPLEX_TCP_USER_TIMEOUT)
            .await
            .map_err(|error| map_connect_error(&error))?;
        let voice = if voice.trim().is_empty() {
            GEMINI_LIVE_DEFAULT_VOICE
        } else {
            voice.trim()
        };
        ws.send(Message::Text(
            GeminiLiveCodec::setup_frame_with_options(
                model,
                voice,
                instructions,
                interrupt_response,
                tool_description,
            )
            .into(),
        ))
        .await
        .map_err(|_| {
            duplex_error(
                "voice_network",
                "The Gemini Live session closed during setup. Try again.",
                true,
            )
        })?;

        let (write, read) = ws.split();
        let (writer_tx, writer_rx) = mpsc::channel(WRITER_CHANNEL_CAPACITY);
        tokio::spawn(run_writer_loop(write, writer_rx));
        Ok(Self {
            read,
            uplink: Arc::new(GeminiLiveUplink { writer_tx }),
            pending_events: VecDeque::new(),
            turn: GeminiTurnTracker::default(),
        })
    }
}

impl DuplexFrontTransport for GeminiLiveTransport {
    fn uplink(&self) -> DuplexUplink {
        DuplexUplink::new(Arc::clone(&self.uplink) as Arc<dyn DuplexFrontUplink>)
    }

    fn next_event<'a>(&'a mut self) -> BoxFuture<'a, Result<Option<DuplexEvent>, DaemonError>> {
        Box::pin(async move {
            loop {
                if let Some(event) = self.pending_events.pop_front() {
                    return Ok(Some(event));
                }
                match self.read.next().await {
                    None => {
                        crate::logging::warn_with_fields(
                            "voice.duplex",
                            "live voice connection closed by peer",
                            serde_json::json!({
                                "provider": "gemini",
                                "close_code": null,
                                "close_reason": "stream_eof",
                            }),
                        );
                        return Ok(None);
                    }
                    Some(Ok(Message::Text(text))) => {
                        let parsed = GeminiLiveCodec::parse_server_frame(text.as_str());
                        self.pending_events.extend(self.turn.track(parsed));
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(text) = std::str::from_utf8(&bytes) {
                            let parsed = GeminiLiveCodec::parse_server_frame(text);
                            self.pending_events.extend(self.turn.track(parsed));
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        self.uplink.send_pong(payload).await;
                    }
                    Some(Ok(Message::Pong(_) | Message::Frame(_))) => continue,
                    Some(Ok(Message::Close(frame))) => {
                        super::duplex::log_peer_close("gemini", frame.as_ref());
                        let reason = frame
                            .map(|close| {
                                super::duplex::sanitize_close_reason(close.reason.as_ref())
                            })
                            .filter(|reason| !reason.is_empty());
                        return Ok(Some(DuplexEvent::SessionClosed { reason }));
                    }
                    Some(Err(error)) => {
                        crate::logging::warn_with_fields(
                            "voice.duplex",
                            "live voice connection read failed",
                            serde_json::json!({
                                "provider": "gemini",
                                "error_kind": super::duplex::ws_error_class(&error),
                            }),
                        );
                        return Err(duplex_error(
                            "voice_network",
                            "The Gemini Live speech connection was interrupted.",
                            true,
                        ));
                    }
                }
            }
        })
    }
}
