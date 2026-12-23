// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Device service v1: how a Chariox kernel talks to a device pack.
//!
//! A device pack is a set of separate programs that serve parts of a device (call audio, camera quirks, panel
//! geometry, ...). Each program listens on a Unix stream socket and answers JSON messages, one message per line.
//! The kernel finds the programs through manifests in `/usr/lib/chariox/devices/*.json` ([`Manifest`]). A service
//! no pack declares uses the kernel's own generic Linux implementation.
//!
//! This crate holds only the wire format: the envelope ([`Request`], [`Response`], [`Event`]), the service and
//! method names ([`services`]), the manifest, line framing ([`read_message`], [`write_message`]), a small server
//! loop a pack program can use ([`server`]) and a fake pack for tests ([`fake`]). It never links kernel code, so a
//! pack program that uses it stays independent of the kernel's licence. The full description is
//! `docs/DEVICE_SERVICE_V1.md` in the Chariox repository.

#[cfg(unix)]
pub mod fake;
#[cfg(unix)]
mod fake_clip;
pub mod manifest;
#[cfg(unix)]
pub mod server;
pub mod services;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, Read, Write};

pub use manifest::{Manifest, ManifestError, ServiceSource};
pub use services::Service;

/// The protocol version this crate speaks. Every message carries it in `v`.
pub const PROTOCOL_VERSION: u32 = 1;

/// The longest message line either side accepts (camera captures carry their bytes inline).
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// The method every service answers first: its version, pack and capability list.
pub const HELLO: &str = "hello";
/// The method that turns a connection into an event stream for the service.
pub const SUBSCRIBE: &str = "subscribe";

/// One request from the kernel. `params` is an object (or absent for methods without parameters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    pub id: u64,
    pub service: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

impl Request {
    pub fn new(id: u64, service: Service, method: &str, params: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            service: service.as_str().to_string(),
            method: method.to_string(),
            params,
        }
    }
}

/// The answer to one request: exactly one of `result` and `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, error: ErrorBody) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// A refusal. `code` is one of [`codes`]; `message` is a sentence a person can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

impl ErrorBody {
    pub fn new(code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            retryable,
        }
    }

    /// The device has no such part, or the pack does not serve this method: the same answer the kernel gives on a
    /// machine without the hardware.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(codes::UNSUPPORTED, message, false)
    }
}

/// Error codes of device service v1.
pub mod codes {
    /// The device or pack has no such part or method. Never retried.
    pub const UNSUPPORTED: &str = "unsupported";
    /// The request is malformed (bad JSON, missing or invalid parameters).
    pub const INVALID_REQUEST: &str = "invalid_request";
    /// The message carries a protocol version the program does not speak.
    pub const VERSION_MISMATCH: &str = "version_mismatch";
    /// The part exists but is busy (another call holds the audio path, the camera is open). May be retried.
    pub const BUSY: &str = "busy";
    /// The part refused or failed; `message` says what happened.
    pub const FAILED: &str = "failed";
}

/// A message a pack sends on a subscribed connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub v: u32,
    pub service: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl Event {
    pub fn new(service: Service, event: &str, data: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            service: service.as_str().to_string(),
            event: event.to_string(),
            data,
        }
    }
}

/// What `hello` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The protocol version the program speaks ([`PROTOCOL_VERSION`]).
    pub protocol: u32,
    pub service: String,
    /// The pack's name and version, as in its manifest.
    pub pack: String,
    pub pack_version: String,
    /// What this program serves: method names and the capability names of [`services`].
    pub capabilities: Vec<String>,
}

/// Writes one message as one line.
pub fn write_message<W: Write, T: Serialize>(writer: &mut W, message: &T) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "device service message is too long",
        ));
    }
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

/// Reads one message line. `Ok(None)` at a clean end of stream.
pub fn read_message<R: BufRead, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    let mut limited = reader.take(MAX_MESSAGE_BYTES as u64 + 2);
    let read = limited.read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > MAX_MESSAGE_BYTES + 1
        || (line.len() == MAX_MESSAGE_BYTES + 1 && line.last() != Some(&b'\n'))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "device service message is too long",
        ));
    }
    if line.last() != Some(&b'\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "device service message ended without a newline",
        ));
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod envelope_tests {
    use super::*;

    #[test]
    fn messages_round_trip_as_single_lines() {
        let request = Request::new(
            7,
            Service::Audio,
            services::audio::START_CALL_AUDIO,
            serde_json::json!({"call_id": "3", "audio_use": "person"}),
        );
        let mut wire = Vec::new();
        write_message(&mut wire, &request).unwrap();
        assert_eq!(wire.iter().filter(|byte| **byte == b'\n').count(), 1);
        let back: Request = read_message(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(back, request);
        assert_eq!(back.v, PROTOCOL_VERSION);
    }

    #[test]
    fn a_line_without_newline_is_refused() {
        let mut wire: &[u8] = br#"{"v":1,"id":1,"result":null}"#;
        let error = read_message::<_, Response>(&mut wire).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn error_answers_carry_the_unsupported_code() {
        let response = Response::err(2, ErrorBody::unsupported("No proximity sensor."));
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["error"]["code"], "unsupported");
        assert_eq!(json["error"]["retryable"], false);
        assert!(json.get("result").is_none());
    }

    #[test]
    fn max_size_message_round_trips_and_oversized_is_refused() {
        let exact = "a".repeat(MAX_MESSAGE_BYTES - 2);
        let mut wire = Vec::with_capacity(MAX_MESSAGE_BYTES + 1);
        write_message(&mut wire, &exact).unwrap();
        assert_eq!(wire.len(), MAX_MESSAGE_BYTES + 1);
        let back: String = read_message(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(back.len(), exact.len());

        let too_long = "a".repeat(MAX_MESSAGE_BYTES - 1);
        let mut oversized_wire = Vec::new();
        assert_eq!(
            write_message(&mut oversized_wire, &too_long)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );

        let mut raw_oversized = vec![b'a'; MAX_MESSAGE_BYTES + 1];
        raw_oversized[0] = b'"';
        raw_oversized[MAX_MESSAGE_BYTES] = b'"';
        raw_oversized.push(b'\n');
        assert_eq!(
            read_message::<_, String>(&mut raw_oversized.as_slice())
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
