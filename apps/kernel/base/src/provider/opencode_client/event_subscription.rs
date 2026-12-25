//! OpenCode SSE event-stream subscription lifecycle.

use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::DaemonError;

use super::http::read_http_headers;
use super::{OpenCodeClient, OpenCodeEvent};

/// After this long without an event a reader looks whether it shall stop.
const EVENT_READ_WAIT: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct OpenCodeEventSubscription {
    pub receiver: Receiver<OpenCodeEvent>,
    stop: Arc<AtomicBool>,
    pub output_notifier: crate::provider::output_ready::ProviderEventNotifier,
}

impl OpenCodeEventSubscription {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(receiver: Receiver<OpenCodeEvent>) -> Self {
        Self {
            receiver,
            output_notifier: Default::default(),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for OpenCodeEventSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads the next line of the stream. A read may time out inside a line, even inside a letter:
/// what came so far stays in `unread` until the rest comes. `None` is the end of the stream.
fn read_line(reader: &mut impl BufRead, unread: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    if reader.read_until(b'\n', unread)? == 0 {
        return Ok(None);
    }
    let line = std::mem::take(unread);
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

impl OpenCodeClient {
    /// The events as OpenCode's own window reads them, as text without chunks: the server sends no
    /// chunks to an HTTP/1.0 reader. A quiet moment is a timeout of a read, not an end.
    pub fn window_events(&self) -> Result<impl Read + Send + 'static, DaemonError> {
        let (stream, buffered_body) = self.open_events("HTTP/1.0", Duration::from_secs(10))?;
        Ok(Cursor::new(buffered_body).chain(stream))
    }

    /// Asks for the events and reads the head of the answer, for which it waits up to `head_wait`.
    fn open_events(
        &self,
        version: &str,
        head_wait: Duration,
    ) -> Result<(TcpStream, Vec<u8>), DaemonError> {
        let failed =
            |error: std::io::Error| self.protocol_error("event_subscribe", error.to_string());
        let address = self.base_url.strip_prefix("http://").ok_or_else(|| {
            self.protocol_error(
                "base_url_parse",
                format!("unsupported OpenCode base URL `{}`", self.base_url),
            )
        })?;
        let mut stream = TcpStream::connect(address).map_err(failed)?;
        stream.set_read_timeout(Some(head_wait)).map_err(failed)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(failed)?;

        let authorization =
            crate::provider::opencode::server_access::authorization_header(&self.base_url);
        let request = format!(
            "GET /api/event {version}\r\nHost: {address}\r\nAccept: text/event-stream\r\nX-Chariox-Provider-Client: kernel\r\n{authorization}Connection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(failed)?;
        let (status_code, buffered_body) = read_http_headers(&mut stream)
            .map_err(|error| self.protocol_error("event_subscribe", error))?;
        if status_code >= 400 {
            return Err(self.protocol_error(
                "event_subscribe",
                format!("OpenCode returned HTTP {status_code}"),
            ));
        }
        stream
            .set_read_timeout(Some(EVENT_READ_WAIT))
            .map_err(failed)?;
        Ok((stream, buffered_body))
    }

    pub fn subscribe_events(&self) -> Result<OpenCodeEventSubscription, DaemonError> {
        let (stream, buffered_body) = self.open_events("HTTP/1.1", EVENT_READ_WAIT)?;

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let provider_run_id = self.provider_run_id.clone();

        let output_notifier = crate::provider::output_ready::ProviderEventNotifier::default();
        let notifier = output_notifier.clone();
        let mut translation = super::v2_turn::EventTranslation::default();
        thread::spawn(move || {
            let mut reader = BufReader::new(Cursor::new(buffered_body).chain(stream));
            let mut unread_line = Vec::new();
            let mut data_lines = Vec::new();
            let mut last_text_message = String::new();
            let mut last_part_message = String::new();
            let mut text_part_ids = std::collections::BTreeSet::new();

            loop {
                if stop_for_thread.load(Ordering::SeqCst) {
                    break;
                }

                match read_line(&mut reader, &mut unread_line) {
                    Ok(None) => break,
                    Ok(Some(line)) => {
                        let line = line.trim_end_matches(['\r', '\n']);
                        if line.is_empty() {
                            if data_lines.is_empty() {
                                continue;
                            }

                            let payload = data_lines.join("\n");
                            data_lines.clear();
                            for event in translation.translate(&payload) {
                                // MP-08 / MP-10: reasoning parts also use a `text`
                                // delta field. Classify from native part metadata,
                                // with bounded diagnostic state and no content.
                                if let OpenCodeEvent::MessagePartUpdated { part } = &event {
                                    if part.kind == "text" {
                                        text_part_ids.insert(part.id.clone());
                                        if text_part_ids.len() > 128 {
                                            text_part_ids.pop_first();
                                        }
                                    } else {
                                        text_part_ids.remove(&part.id);
                                    }
                                }
                                // MP-08 / MP-10: first-part/first-text timestamps at
                                // the reader, before the output pump. No content.
                                let first = match &event {
                                    OpenCodeEvent::MessagePartUpdated { part }
                                        if part.message_id != last_part_message =>
                                    {
                                        last_part_message.clone_from(&part.message_id);
                                        Some(("first part received", &part.message_id, &part.id))
                                    }
                                    OpenCodeEvent::MessagePartDelta {
                                        message_id,
                                        part_id,
                                        delta,
                                        field,
                                        ..
                                    } if field == "text"
                                        && text_part_ids.contains(part_id)
                                        && !delta.is_empty()
                                        && *message_id != last_text_message =>
                                    {
                                        last_text_message.clone_from(message_id);
                                        Some(("first text delta received", message_id, part_id))
                                    }
                                    _ => None,
                                };
                                if let Some((stage, message_id, part_id)) = first {
                                    crate::logging::debug_with_fields(
                                        "daemon.provider.opencode.timing",
                                        stage,
                                        serde_json::json!({"provider_run_id": provider_run_id,
                                            "message_id": message_id, "part_id": part_id}),
                                    );
                                }
                                if notifier.send(&tx, event).is_err() {
                                    return;
                                }
                            }
                            continue;
                        }

                        if let Some(data) = line.strip_prefix("data:") {
                            data_lines.push(data.trim_start().to_string());
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
        });

        Ok(OpenCodeEventSubscription {
            receiver: rx,
            stop,
            output_notifier,
        })
    }

    pub fn subscribe_events_with_retry(
        &self,
        timeout: Duration,
        retry_interval: Duration,
    ) -> Result<OpenCodeEventSubscription, DaemonError> {
        let deadline = Instant::now() + timeout;
        let mut last_error = None;

        loop {
            match self.subscribe_events() {
                Ok(subscription) => return Ok(subscription),
                Err(error) if Instant::now() < deadline => {
                    last_error = Some(error);
                    std::thread::sleep(retry_interval);
                }
                Err(error) => return Err(last_error.unwrap_or(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::ErrorKind;

    /// Gives one part per read; `None` is a read that times out.
    struct Parts(VecDeque<Option<&'static [u8]>>);

    impl Read for Parts {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                Some(Some(part)) => {
                    buffer[..part.len()].copy_from_slice(part);
                    Ok(part.len())
                }
                Some(None) => Err(ErrorKind::WouldBlock.into()),
                None => Ok(0),
            }
        }
    }

    #[test]
    fn a_pause_inside_a_line_or_a_letter_loses_nothing() {
        // The letter \u{fc} is the two bytes C3 BC; the stream pauses between them.
        let parts: [Option<&[u8]>; 6] = [
            Some(b"data: first\ndata: sec"),
            None,
            Some(b"ond gr\xc3"),
            None,
            None,
            Some(b"\xbcn\n\n"),
        ];
        let mut reader = BufReader::new(Parts(parts.into()));
        let (mut unread, mut lines) = (Vec::new(), Vec::new());
        loop {
            match read_line(&mut reader, &mut unread) {
                Ok(Some(line)) => lines.push(line),
                Ok(None) => break,
                Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
            }
        }
        assert_eq!(lines, ["data: first\n", "data: second gr\u{fc}n\n", "\n"]);
    }
}
