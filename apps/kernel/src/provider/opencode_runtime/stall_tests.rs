//! Regression tests for Row 852: stalled OpenCode `opencode serve` endpoints
//! that accept TCP connections and stop answering (`EAGAIN` / timeout).

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::prompt_assembly::{PromptEnvelope, PromptManifest};
use crate::provider::opencode_binding::submit_opencode_prompt;
use crate::provider::opencode_client::OpenCodeEventSubscription;
use crate::provider::{TurnOutcome, TurnOutcomeKind};

use super::{drain_opencode_events, tests::test_run, OpenCodeRuntimeState};

struct HangingHttpServer {
    endpoint: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl HangingHttpServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("hanging listener should bind");
        listener
            .set_nonblocking(true)
            .expect("hanging listener should be nonblocking");
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let server_requests = Arc::clone(&requests);
        let server_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut held_streams: Vec<TcpStream> = Vec::new();
            while !server_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut buf = [0_u8; 1024];
                        if let Ok(count) = stream.read(&mut buf) {
                            if let Some(first_line) =
                                String::from_utf8_lossy(&buf[..count]).lines().next()
                            {
                                server_requests.lock().unwrap().push(first_line.to_string());
                            }
                        }
                        // Hold the socket open without replying to reproduce a stalled
                        // `opencode serve` process that triggers Linux EAGAIN on SO_RCVTIMEO.
                        held_streams.push(stream);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            drop(held_streams);
        });
        Self {
            endpoint,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for HangingHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn stalled_session_status_reports_retryable_provider_crashed_outcome() {
    let server = HangingHttpServer::start();
    let (_tx, rx) = mpsc::channel();
    let mut state = OpenCodeRuntimeState::new(
        server.endpoint.clone(),
        "session-1".into(),
        OpenCodeEventSubscription::for_tests(rx),
    );
    state.note_prompt_submitted("user-1".into());

    let error = drain_opencode_events(&test_run(), &mut state, None)
        .err()
        .expect("a stalled session_status endpoint must fail the poll");
    assert!(
        server
            .requests()
            .iter()
            .any(|line| line.starts_with("GET /session/status ")),
        "expected GET /session/status request, got: {:?}",
        server.requests()
    );
    let outcome = TurnOutcome::classify("opencode", &error.to_string());
    assert_eq!(
        (outcome.kind, outcome.retryable),
        (TurnOutcomeKind::ProviderCrashed, true),
        "stalled OpenCode server must classify as retryable provider_crashed, got {outcome:?} for `{error}`"
    );
    assert_eq!(
        outcome.reason,
        "The provider no longer answered, so Chariox stopped it."
    );
}

#[test]
fn idle_stalled_server_before_prompt_write_requests_fresh_run_redispatch() {
    let server = HangingHttpServer::start();
    let (_tx, rx) = mpsc::channel();
    let mut state = OpenCodeRuntimeState::new(
        server.endpoint.clone(),
        "session-1".into(),
        OpenCodeEventSubscription::for_tests(rx),
    );
    // Simulate a managed run that completed an earlier turn and then stalled while idle.
    state.note_prompt_submitted("user-previous".into());
    state.active_user_message_id = None;

    let envelope = PromptEnvelope::new("follow-up turn", "", Vec::new(), PromptManifest::default());
    let started = Instant::now();
    let error = submit_opencode_prompt(&test_run(), &mut state, &envelope)
        .expect_err("stalled PATCH /session should fail");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "idle stalled dispatch must fail in bounded time, took {:?}",
        started.elapsed()
    );
    assert!(
        matches!(error, DaemonError::IdleProviderProcessExited { .. }),
        "an idle managed OpenCode server that stalls before prompt write must return IdleProviderProcessExited for transparent redispatch, got: {error:?}"
    );
}

#[test]
fn fresh_run_stalled_before_first_prompt_does_not_loop_redispatch() {
    let server = HangingHttpServer::start();
    let (_tx, rx) = mpsc::channel();
    let mut state = OpenCodeRuntimeState::new(
        server.endpoint.clone(),
        "session-1".into(),
        OpenCodeEventSubscription::for_tests(rx),
    );
    let envelope = PromptEnvelope::new("first turn", "", Vec::new(), PromptManifest::default());
    let error = submit_opencode_prompt(&test_run(), &mut state, &envelope)
        .expect_err("stalled PATCH /session should fail");
    assert!(
        !matches!(error, DaemonError::IdleProviderProcessExited { .. }),
        "a brand-new run that has never submitted a prompt must fail cleanly instead of looping redispatch"
    );
    let outcome = TurnOutcome::classify("opencode", &error.to_string());
    assert_eq!(
        (outcome.kind, outcome.retryable),
        (TurnOutcomeKind::ProviderCrashed, true),
        "stalled first-prompt dispatch must classify as retryable provider_crashed, got {outcome:?} for `{error}`"
    );
    assert_eq!(
        outcome.reason,
        "The provider no longer answered, so Chariox stopped it."
    );
}

#[test]
fn non_stall_opencode_errors_preserve_existing_classification() {
    let upstream = TurnOutcome::classify("opencode", "fetch failed: request timed out");
    assert_eq!(
        (upstream.kind, upstream.retryable),
        (TurnOutcomeKind::Network, true),
        "upstream OpenCode network timeout must remain Network, got {upstream:?}"
    );

    let http_error = TurnOutcome::classify(
        "opencode",
        "provider protocol `session_prompt` failed for run `run-1`: OpenCode returned HTTP 500",
    );
    assert_eq!(
        (http_error.kind, http_error.retryable),
        (TurnOutcomeKind::Other, false),
        "non-stall OpenCode HTTP 500 must not be misclassified as ProviderCrashed, got {http_error:?}"
    );
}

#[test]
fn opencode_empty_idle_failure_uses_plain_words_and_is_retryable() {
    let outcome = TurnOutcome::classify(
        "opencode",
        super::drain::OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE,
    );
    assert_eq!(
        (outcome.kind, outcome.retryable),
        (TurnOutcomeKind::StreamEnded, true),
        "empty-idle OpenCode stop must classify as retryable StreamEnded: {outcome:?}"
    );
    let notice = outcome.notice();
    let lower = notice.to_ascii_lowercase();
    for forbidden in [
        "assistant output",
        "provider session",
        "kernel",
        "check the provider account",
    ] {
        assert!(
            !lower.contains(forbidden),
            "OpenCode empty-idle notice leaked `{forbidden}`: `{notice}`"
        );
    }
}
