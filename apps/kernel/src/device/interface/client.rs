// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The kernel's client of one pack program: one request per connection, bounded by a deadline.

use super::wire::{self, Event, Hello, Request, Response, Service};
use crate::error::DaemonError;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long one request may take, connect to answer. Call audio switches (a sound server profile change) are the
/// slowest requests a pack answers; callaudiod's own limit is 15 s.
pub const DEFAULT_REQUEST_LIMIT: Duration = Duration::from_secs(20);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PackClient {
    service: Service,
    socket: PathBuf,
    limit: Duration,
}

impl PackClient {
    pub fn new(service: Service, socket: &Path) -> Self {
        Self {
            service,
            socket: socket.to_path_buf(),
            limit: DEFAULT_REQUEST_LIMIT,
        }
    }

    pub fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// How long one request may take on this client.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    pub fn service(&self) -> Service {
        self.service
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    fn unreachable(&self, error: &std::io::Error) -> DaemonError {
        DaemonError::RelayTransport {
            operation: "device",
            code: format!("device_{}_unreachable", self.service.as_str()),
            message: format!(
                "The device's {} service did not answer ({}).",
                self.service,
                error.kind()
            ),
            retryable: true,
        }
    }

    fn connect(&self) -> Result<UnixStream, DaemonError> {
        let stream = UnixStream::connect(&self.socket).map_err(|error| self.unreachable(&error))?;
        stream
            .set_read_timeout(Some(self.limit))
            .and_then(|()| stream.set_write_timeout(Some(self.limit)))
            .map_err(|error| self.unreachable(&error))?;
        Ok(stream)
    }

    /// Sends one request and returns its result, or the pack's refusal as a kernel error.
    pub fn call_value(&self, method: &str, params: Value) -> Result<Value, DaemonError> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let stream = self.connect()?;
        let mut writer = stream
            .try_clone()
            .map_err(|error| self.unreachable(&error))?;
        wire::write_message(&mut writer, &Request::new(id, self.service, method, params))
            .map_err(|error| self.unreachable(&error))?;
        let response: Response = wire::read_message(&mut BufReader::new(stream))
            .map_err(|error| self.unreachable(&error))?
            .ok_or_else(|| {
                self.unreachable(&std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
            })?;
        if response.id != id || response.v != wire::PROTOCOL_VERSION {
            return Err(self.unreachable(&std::io::Error::from(std::io::ErrorKind::InvalidData)));
        }
        match (response.result, response.error) {
            (_, Some(error)) => Err(DaemonError::RelayTransport {
                operation: "device",
                code: format!("device_{}_{}", self.service.as_str(), error.code),
                message: error.message,
                retryable: error.retryable,
            }),
            (result, None) => Ok(result.unwrap_or(Value::Null)),
        }
    }

    pub fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<T, DaemonError> {
        let params = serde_json::to_value(params).map_err(|error| DaemonError::RelayTransport {
            operation: "device",
            code: "device_request_invalid".into(),
            message: error.to_string(),
            retryable: false,
        })?;
        let value = self.call_value(method, params)?;
        serde_json::from_value(value).map_err(|error| DaemonError::RelayTransport {
            operation: "device",
            code: format!("device_{}_bad_answer", self.service.as_str()),
            message: format!(
                "The device's {} service answered `{method}` in an unknown shape: {error}",
                self.service
            ),
            retryable: false,
        })
    }

    /// The same request off the async runtime.
    pub async fn call_async<T: DeserializeOwned + Send + 'static>(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<T, DaemonError> {
        let client = self.clone();
        tokio::task::spawn_blocking(move || client.call(method, params))
            .await
            .map_err(|error| DaemonError::RelayTransport {
                operation: "device",
                code: "device_request_failed".into(),
                message: error.to_string(),
                retryable: true,
            })?
    }

    pub fn hello(&self) -> Result<Hello, DaemonError> {
        self.call(wire::HELLO, Value::Null)
    }

    /// Opens the service's event stream. The stream has no read deadline: events come when the device has some.
    pub fn subscribe(&self) -> Result<EventStream, DaemonError> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let stream = self.connect()?;
        let mut writer = stream
            .try_clone()
            .map_err(|error| self.unreachable(&error))?;
        wire::write_message(
            &mut writer,
            &Request::new(id, self.service, wire::SUBSCRIBE, Value::Null),
        )
        .map_err(|error| self.unreachable(&error))?;
        let mut reader = BufReader::new(stream);
        let response: Response = wire::read_message(&mut reader)
            .map_err(|error| self.unreachable(&error))?
            .ok_or_else(|| {
                self.unreachable(&std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
            })?;
        if let Some(error) = response.error {
            return Err(DaemonError::RelayTransport {
                operation: "device",
                code: format!("device_{}_{}", self.service.as_str(), error.code),
                message: error.message,
                retryable: error.retryable,
            });
        }
        reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(|error| self.unreachable(&error))?;
        Ok(EventStream { reader })
    }
}

/// Events of one subscription, until the pack hangs up.
pub struct EventStream {
    reader: BufReader<UnixStream>,
}

impl EventStream {
    /// Closes the stream from another thread (the reader then sees the end).
    pub fn closer(&self) -> std::io::Result<UnixStream> {
        self.reader.get_ref().try_clone()
    }
}

impl Iterator for EventStream {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        loop {
            match wire::read_message::<_, Event>(&mut self.reader) {
                Ok(Some(event)) if event.v == wire::PROTOCOL_VERSION => return Some(event),
                // A message of another version: skip it, the next may be ours.
                Ok(Some(_)) => continue,
                Ok(None) | Err(_) => return None,
            }
        }
    }
}
