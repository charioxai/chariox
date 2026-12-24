// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What OpenCode's own terminal window asks of the server the kernel runs for an agent.
//!
//! The window never learns the server's password. Its requests reach this kernel as kernel
//! requests, from another machine as well, and this module puts them to the server.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::error::DaemonError;
use crate::local::{NativeServerOperation, NativeServerResult};
use crate::provider::opencode_client::OpenCodeClient;
use crate::provider::{AgentEndpointMode, RuntimeProviderRun};

/// The server starts slow work and answers at once, so a silent request is a broken one.
pub(crate) const REQUEST_LIMIT: Duration = Duration::from_secs(30);
/// The largest answer that is passed on. The refusal names it.
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// The longest one read of the events waits.
const MAX_READ_WAIT: Duration = Duration::from_secs(20);
/// A stream nobody reads ends: its window is gone, or its machine.
const UNREAD_LIMIT: Duration = Duration::from_secs(60);
/// More unread events than this end the stream; the window then reads the conversation again.
const MAX_UNREAD_BYTES: usize = 8 * 1024 * 1024;
/// One answer carries whole events up to about this much.
const READ_BYTES: usize = 1024 * 1024;
/// One window keeps one stream; a few more are left over while it reconnects.
const MAX_STREAMS_OF_A_RUN: usize = 8;

/// Puts one request of the window to the server of `run`, which this kernel started.
pub(crate) async fn ask_opencode_server(
    run: &RuntimeProviderRun,
    operation: NativeServerOperation,
) -> Result<NativeServerResult, DaemonError> {
    let run_id = run.id().to_string();
    match operation {
        NativeServerOperation::Request { method, path, body } => {
            let method = passed_on(&method, &path, run.provider_session_id())?;
            let client = client_of(run)?;
            let asked = path.clone();
            let (status, answer) = blocking(move || {
                client.window_request(method, &asked, body.as_ref(), REQUEST_LIMIT)
            })
            .await?;
            if answer.len() > MAX_BODY_BYTES {
                return Err(refused(
                    "OpenCode's answer is larger than 8 MB; open this conversation in Chariox instead"
.into(),
                ));
            }
            let answer = if status == 200 {
                without_keys(&path, answer)?
            } else {
                answer
            };
            let body = String::from_utf8(answer)
                .map_err(|_| refused("OpenCode answered with something other than text".into()))?;
            Ok(NativeServerResult::Response { status, body })
        }
        NativeServerOperation::OpenEvents => {
            let client = client_of(run)?;
            let events = blocking(move || client.window_events()).await?;
            Ok(NativeServerResult::EventsOpened {
                stream_id: EventStream::start(run_id, events),
            })
        }
        NativeServerOperation::ReadEvents {
            stream_id,
            after,
            wait_ms,
        } => Ok(match find_stream(&stream_id, &run_id) {
            Some(stream) => {
                let wait = Duration::from_millis(wait_ms).min(MAX_READ_WAIT);
                stream.read(after, wait).await
            }
            // Closed, or from before a restart of this kernel.
            None => ended(after),
        }),
        NativeServerOperation::CloseEvents { stream_id } => {
            if let Some(stream) = find_stream(&stream_id, &run_id) {
                stream.close();
            }
            Ok(NativeServerResult::EventsClosed)
        }
    }
}

fn client_of(run: &RuntimeProviderRun) -> Result<OpenCodeClient, DaemonError> {
    let own_server =
        run.adapter_key() == "opencode" && run.endpoint_mode() == AgentEndpointMode::Managed;
    let address = run
        .structured_endpoint()
        .filter(|address| own_server && address.starts_with("http://127.0.0.1:"))
        .ok_or_else(|| {
            refused("this agent has no OpenCode server of this kernel to show in a window".into())
        })?;
    OpenCodeClient::new(run.id(), address)
}

/// What OpenCode's window reads below `/api/` to show the conversation, its folder and its menus.
/// `*` stands for one step.
const READS: &[&str] = &[
    "agent",
    "command",
    "config",
    "experimental/flag",
    "experimental/job",
    "experimental/migration/v1",
    "experimental/session/*/terminal",
    "experimental/usage/limits",
    "form",
    "fs/find",
    "fs/list",
    "info",
    "integration",
    "location",
    "mcp",
    "mcp/resource",
    "model",
    "plugin",
    "project",
    "provider",
    "reference",
    "session",
    "session/*",
    "session/*/context",
    "session/*/diff",
    "session/*/form",
    "session/*/inbox",
    "session/*/message",
    "session/*/message/*",
    "session/*/permission",
    "shell",
    "skill",
    "vcs",
    "vcs/diff",
    "vcs/status",
];
/// What the window may do in the agent's own conversation: mark it as seen, run a command of the
/// project, shorten the conversation, answer a question of the model.
const OWN_WRITES: &[&str] = &["command", "compact", "form/*/reply", "view"];
/// A question asked with POST that changes nothing.
const GOAL_READ: &str = "rpc/opencode.goal/get";

/// The method, if this is one of the requests OpenCode's window needs. Prompts, stops, the model,
/// the agent and the answers to permission questions are the kernel's own requests, events come
/// as a stream, and sign-ins belong to Chariox's accounts.
fn passed_on(
    method: &str,
    path: &str,
    conversation: Option<&str>,
) -> Result<&'static str, DaemonError> {
    let route = path.split('?').next().unwrap_or_default();
    // One spelling for one address, and nothing that ends the request line.
    let plain = path
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && byte != b'#')
        && !route.contains(['%', '\\'])
        && !route
            .split('/')
            .skip(1)
            .any(|step| matches!(step, "" | "." | ".."));
    let known = route
        .strip_prefix("/api/")
        .filter(|_| plain)
        .and_then(|route| match method {
            "GET" => matches_one(READS, route).then_some("GET"),
            "POST" => {
                let own = conversation
                    .and_then(|id| route.strip_prefix("session/")?.strip_prefix(id))
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|rest| matches_one(OWN_WRITES, rest));
                (own || route == GOAL_READ).then_some("POST")
            }
            _ => None,
        });
    known.ok_or_else(|| {
        refused("this is not available in OpenCode's own window; use Chariox for it".into())
    })
}

/// The answer without the keys the server's settings hold: the token for Chariox's tools and the
/// person's own provider keys. Of the settings the window uses the default model only.
fn without_keys(path: &str, answer: Vec<u8>) -> Result<Vec<u8>, DaemonError> {
    let route = path.split('?').next().unwrap_or_default();
    if !matches!(
        route,
        "/api/agent" | "/api/config" | "/api/integration" | "/api/model" | "/api/provider"
    ) {
        return Ok(answer);
    }
    let unreadable = |_| refused("OpenCode gave an answer Chariox cannot read".into());
    let mut answer: serde_json::Value = serde_json::from_slice(&answer).map_err(unreadable)?;
    if route == "/api/config" {
        let models: Vec<_> = answer
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["type"] == "document")
            .filter_map(|entry| entry["info"].get("model"))
            .map(|model| serde_json::json!({"type": "document", "info": {"model": model}}))
            .collect();
        answer = models.into();
    } else {
        empty_settings(&mut answer);
        // The mark is a provider without a use: neither a choice nor something to sign in to.
        if let Some(listed) = answer["data"].as_array_mut() {
            listed.retain(|entry| entry["id"] != super::MODEL_LIST_END);
        }
    }
    serde_json::to_vec(&answer).map_err(unreadable)
}

fn empty_settings(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            for (name, field) in fields {
                if matches!(name.as_str(), "settings" | "headers" | "body") {
                    *field = serde_json::json!({});
                } else {
                    empty_settings(field);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(empty_settings),
        _ => {}
    }
}

fn matches_one(patterns: &[&str], route: &str) -> bool {
    patterns.iter().any(|pattern| {
        pattern.split('/').count() == route.split('/').count()
            && pattern
                .split('/')
                .zip(route.split('/'))
                .all(|(expected, step)| expected == "*" || expected == step)
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| refused(format!("the request to OpenCode stopped: {error}")))?
}

fn refused(message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: "native_provider_server_refused".into(),
        message,
    }
}

fn ended(next: u64) -> NativeServerResult {
    NativeServerResult::Events {
        events: Vec::new(),
        next,
        ended: true,
    }
}

/// The events of one connection to the server, kept until the window has read them.
struct EventStream {
    run_id: String,
    kept: Mutex<Kept>,
    changed: watch::Sender<()>,
}

struct Kept {
    /// How many events were read and dropped, which is the position of the first one kept.
    dropped: u64,
    events: VecDeque<String>,
    bytes: usize,
    ended: bool,
    read_at: Instant,
}

static STREAMS: OnceLock<Mutex<BTreeMap<String, Arc<EventStream>>>> = OnceLock::new();

fn streams() -> MutexGuard<'static, BTreeMap<String, Arc<EventStream>>> {
    STREAMS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn find_stream(stream_id: &str, run_id: &str) -> Option<Arc<EventStream>> {
    streams()
        .get(stream_id)
        .filter(|stream| stream.run_id == run_id)
        .cloned()
}

impl EventStream {
    fn start(run_id: String, events: impl std::io::Read + Send + 'static) -> String {
        let stream_id = uuid::Uuid::new_v4().to_string();
        let stream = Arc::new(Self {
            run_id,
            kept: Mutex::new(Kept {
                dropped: 0,
                events: VecDeque::new(),
                bytes: 0,
                ended: false,
                read_at: Instant::now(),
            }),
            changed: watch::Sender::new(()),
        });
        let mut open = streams();
        let of_this_run: Vec<_> = open
            .values()
            .filter(|other| other.run_id == stream.run_id)
            .cloned()
            .collect();
        if of_this_run.len() >= MAX_STREAMS_OF_A_RUN {
            if let Some(oldest) = of_this_run.iter().min_by_key(|other| other.kept().read_at) {
                oldest.end();
            }
        }
        open.insert(stream_id.clone(), Arc::clone(&stream));
        drop(open);
        let id = stream_id.clone();
        std::thread::spawn(move || {
            stream.follow(BufReader::new(events));
            stream.end();
            // The window may still read what is left; without it the stream goes.
            while !stream.is_done() {
                std::thread::sleep(Duration::from_millis(500));
            }
            streams().remove(&id);
        });
        stream_id
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self) {
        self.kept().ended = true;
        self.changed.send_replace(());
    }

    /// Nobody reads what is left.
    fn close(&self) {
        let mut kept = self.kept();
        kept.events.clear();
        kept.bytes = 0;
        drop(kept);
        self.end();
    }

    fn is_done(&self) -> bool {
        let kept = self.kept();
        (kept.ended && kept.events.is_empty()) || kept.read_at.elapsed() > UNREAD_LIMIT
    }

    /// Takes the events apart at their empty lines, until the server or the window ends them.
    fn follow(&self, mut events: impl BufRead) {
        let mut frame = Vec::new();
        let mut line_start = 0;
        loop {
            match events.read_until(b'\n', &mut frame) {
                Ok(0) => return,
                Ok(_) if frame.ends_with(b"\n") => {
                    let line = frame[line_start..].trim_ascii_end();
                    if !line.is_empty() {
                        line_start = frame.len();
                    } else {
                        let text = String::from_utf8_lossy(&frame[..line_start])
                            .trim_end()
                            .to_string();
                        frame.clear();
                        line_start = 0;
                        if !text.is_empty() && !self.keep(text) {
                            return;
                        }
                    }
                }
                // The end of the connection in the middle of a line.
                Ok(_) => return,
                // A quiet moment; what was read of the line so far stays in `frame`.
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
            let kept = self.kept();
            if kept.ended || kept.read_at.elapsed() > UNREAD_LIMIT || frame.len() > MAX_UNREAD_BYTES
            {
                return;
            }
        }
    }

    /// False when too much waits to be read.
    fn keep(&self, event: String) -> bool {
        let mut kept = self.kept();
        if kept.bytes + event.len() > MAX_UNREAD_BYTES {
            return false;
        }
        kept.bytes += event.len();
        kept.events.push_back(event);
        drop(kept);
        self.changed.send_replace(());
        true
    }

    async fn read(&self, after: u64, wait: Duration) -> NativeServerResult {
        let deadline = tokio::time::Instant::now() + wait;
        let mut changed = self.changed.subscribe();
        loop {
            changed.mark_unchanged();
            if let Some(events) = self.events_after(after) {
                return events;
            }
            if tokio::time::timeout_at(deadline, changed.changed())
                .await
                .is_err()
            {
                self.kept().read_at = Instant::now();
                return NativeServerResult::Events {
                    events: Vec::new(),
                    next: after,
                    ended: false,
                };
            }
        }
    }

    /// Drops the first `after` events, which the window has, and names the next ones; nothing
    /// while there are none.
    fn events_after(&self, after: u64) -> Option<NativeServerResult> {
        let mut kept = self.kept();
        kept.read_at = Instant::now();
        // A position that is no longer here, or was never reached: events would be missing.
        if after < kept.dropped || after > kept.dropped + kept.events.len() as u64 {
            return Some(ended(after));
        }
        while kept.dropped < after {
            let read = kept.events.pop_front()?;
            kept.bytes -= read.len();
            kept.dropped += 1;
        }
        let mut bytes = 0;
        let events: Vec<String> = kept
            .events
            .iter()
            .take_while(|event| {
                let first = bytes == 0;
                bytes += event.len();
                first || bytes <= READ_BYTES
            })
            .cloned()
            .collect();
        if events.is_empty() && !kept.ended {
            return None;
        }
        Some(NativeServerResult::Events {
            next: after + events.len() as u64,
            ended: kept.ended && events.len() == kept.events.len(),
            events,
        })
    }
}

#[cfg(test)]
#[path = "window_tests.rs"]
mod tests;
