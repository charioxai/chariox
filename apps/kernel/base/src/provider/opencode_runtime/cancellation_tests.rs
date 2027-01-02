use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::provider::opencode_client::wire_fixture;

#[test]
fn a_session_error_fails_only_its_own_prompt() {
    {
        // Late abort error does not fail follow up with old snapshot error.
        check_session_error(false);
    }
    {
        // Reused session still reports a correlated current prompt error.
        check_session_error(true);
    }
}

fn check_session_error(current_error: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        for _ in 0..if current_error { 1 } else { 3 } {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = String::new();
            while !request.contains("\r\n\r\n") {
                let mut buf = [0; 1024];
                let size = stream.read(&mut buf).unwrap();
                assert!(size > 0);
                request.push_str(std::str::from_utf8(&buf[..size]).unwrap());
            }
            let user = if current_error {
                "user-next"
            } else {
                "user-cancelled"
            };
            let message = if current_error {
                "Current turn failed"
            } else {
                "Aborted"
            };
            let response = wire_fixture::answer(
                &request,
                &serde_json::json!({"session-1": {"type": "busy"}}),
                &serde_json::json!([{"info": {
                    "id": "assistant-error", "sessionID": "session-1", "role": "assistant",
                    "parentID": user, "error": {"name": "APIError", "data": {"message": message}}
                }, "parts": []}]),
            )
            .unwrap_or_else(|| panic!("unexpected request: {request}"));
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
    });
    let (tx, rx) = mpsc::channel();
    let mut state = OpenCodeRuntimeState::new(
        endpoint,
        "session-1".to_string(),
        crate::provider::OpenCodeEventSubscription::for_tests(rx),
    );
    state.note_prompt_submitted("user-cancelled".to_string());
    state.settle_aborted_turn(&[]);
    state.note_prompt_submitted("user-next".to_string());
    tx.send(crate::provider::OpenCodeEvent::SessionError {
        session_id: "session-1".to_string(),
        message: "Aborted".to_string(),
    })
    .unwrap();
    let result = drain_opencode_events(&tests::test_run(), &mut state, None).unwrap();
    if current_error {
        assert_eq!(
            result.terminal_failure.as_deref(),
            Some("Current turn failed")
        );
        assert!(result.prompt_completed);
        assert!(result.explicit_provider_error);
        assert!(state.active_user_message_id.is_none());
    } else {
        assert!(result.terminal_failure.is_none());
        assert!(!result.prompt_completed);
        assert_eq!(state.active_user_message_id.as_deref(), Some("user-next"));
    }
    server.join().unwrap();
}

#[test]
fn an_error_without_an_assistant_settles_only_the_correlated_idle_prompt() {
    {
        // Reused session settles an idle follow up error before assistant creation.
        check_error_without_assistant("user-next", "idle", true);
    }
    {
        // Uncorrelated error does not fail a busy follow up after the grace period.
        check_error_without_assistant("user-next", "busy", false);
    }
    {
        // Uncorrelated error requires the current user in the idle snapshot.
        check_error_without_assistant("user-cancelled", "idle", false);
    }
}

fn check_error_without_assistant(user_id: &str, status: &str, expect_failure: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let user_id = user_id.to_string();
    let status = status.to_string();
    let done = Arc::new(AtomicBool::new(false));
    let settled = Arc::clone(&done);
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !settled.load(Ordering::Acquire) {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if settled.load(Ordering::Acquire) {
                            return;
                        }
                        assert!(Instant::now() < deadline, "missing fixture request");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let request = String::from_utf8(
                crate::test_support::http_fixture::read_http_request(&mut stream).unwrap(),
            )
            .unwrap();
            assert!(!request.is_empty());
            // The list still holds the model; OpenCode refuses it only after it has taken the
            // prompt, which is the later error under test.
            let response = wire_fixture::models(&request, &[("missing", &["model"])])
                .or_else(|| {
                    wire_fixture::answer(
                        &request,
                        &serde_json::json!({"session-1": {"type": status}}),
                        &serde_json::json!([{"info": {
                            "id": user_id, "sessionID": "session-1", "role": "user"
                        }, "parts": []}]),
                    )
                })
                .unwrap_or_default();
            let code = if response.is_empty() { 204 } else { 200 };
            let reply = format!(
                "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            );
            crate::test_support::http_fixture::write_http_response(&mut stream, reply.as_bytes())
                .unwrap();
        }
    });
    let (tx, rx) = mpsc::channel();
    let mut state = OpenCodeRuntimeState::new(
        endpoint.clone(),
        "session-1".to_string(),
        crate::provider::OpenCodeEventSubscription::for_tests(rx),
    );
    state.note_prompt_submitted("user-cancelled".to_string());
    state.settle_aborted_turn(&[]);
    crate::provider::OpenCodeClient::new("provider-run-1", &endpoint)
        .unwrap()
        .submit_prompt(
            "session-1",
            "user-next",
            "continue",
            &[],
            None,
            Some("missing/model"),
            None,
            crate::provider::AgentExecutionMode::Build,
            false,
            None,
        )
        .unwrap();
    state.note_prompt_submitted("user-next".to_string());
    tx.send(crate::provider::OpenCodeEvent::SessionError {
        session_id: "session-1".to_string(),
        message: "Model not found".to_string(),
    })
    .unwrap();
    let pending = drain_opencode_events(&tests::test_run(), &mut state, None).unwrap();
    assert!(
        !pending.prompt_completed,
        "allow asynchronous provider admission to settle"
    );
    std::thread::sleep(Duration::from_millis(5050));
    let settled = drain_opencode_events(&tests::test_run(), &mut state, None).unwrap();
    done.store(true, Ordering::Release);
    server.join().unwrap();
    if expect_failure {
        assert!(
            settled.prompt_completed,
            "idle accepted turn must not stay active forever"
        );
        let error = settled.terminal_failure.unwrap();
        assert!(error.contains("Model not found"), "{error}");
        assert!(
            !settled.explicit_provider_error,
            "an unscoped error remains uncorrelated"
        );
        assert!(state.active_user_message_id.is_none());
    } else {
        assert!(!settled.prompt_completed);
        assert!(settled.terminal_failure.is_none());
        assert_eq!(state.active_user_message_id.as_deref(), Some("user-next"));
    }
}
