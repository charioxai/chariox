use super::*;
use crate::prompt_assembly::PromptManifest;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Instant;
use tokio_tungstenite::tungstenite::{accept, Message};

const DEADLINE: Duration = Duration::from_secs(5);

struct FixtureServer(Option<JoinHandle<usize>>);
impl Drop for FixtureServer {
    fn drop(&mut self) {
        if let Some(server) = self.0.take() {
            let _ = server.join();
        }
    }
}

fn connection(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_read_timeout(Some(DEADLINE)).unwrap();
                stream.set_write_timeout(Some(DEADLINE)).unwrap();
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "Codex fixture connection timed out"
                );
                thread::yield_now();
            }
            Err(error) => panic!("Codex fixture accept: {error}"),
        }
    }
}

fn batches(resume: bool, reported: &str, selections: &[&str]) -> Vec<ProviderPromptSignalBatch> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let reported = reported.to_string();
    let mut server = FixtureServer(Some(thread::spawn(move || {
        let mut ready = connection(&listener);
        let mut request = [0u8; 2048];
        let count = ready.read(&mut request).unwrap();
        assert!(std::str::from_utf8(&request[..count])
            .unwrap()
            .starts_with("GET /readyz"));
        ready
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        drop(ready);
        let mut socket = accept(connection(&listener)).unwrap();
        let mut turns = 0;
        loop {
            let request: Value = match socket.read() {
                Ok(Message::Text(text)) => serde_json::from_str(&text).unwrap(),
                Ok(Message::Close(_)) | Err(_) => break,
                _ => continue,
            };
            let method = request["method"].as_str().unwrap();
            let result = match method {
                "initialize" => json!({}),
                "initialized" => continue,
                "thread/start" | "thread/resume" => {
                    assert_eq!(
                        method,
                        if resume {
                            "thread/resume"
                        } else {
                            "thread/start"
                        }
                    );
                    json!({"thread":{"id":"confirmed-thread"},"model":reported})
                }
                "turn/start" => {
                    turns += 1;
                    // Buffer official counters before the RPC acknowledgement:
                    // the normal actor poll must pair them with thread evidence.
                    socket.send(Message::Text(json!({
                        "method":"thread/tokenUsage/updated",
                        "params":{"threadId":"confirmed-thread","turnId":format!("turn-{turns}"),
                            "tokenUsage":{"total":{"inputTokens":30 * turns,"cachedInputTokens":10 * turns,
                                "outputTokens":7 * turns,"reasoningOutputTokens":2 * turns,"totalTokens":37 * turns}}}
                    }).to_string().into())).unwrap();
                    json!({"turn":{"id":format!("turn-{turns}")}})
                }
                "thread/turns/list" => json!({"data":[],"nextCursor":null}),
                "turn/interrupt" => json!({}),
                other => panic!("unexpected Codex accounting RPC {other}"),
            };
            socket
                .send(Message::Text(
                    json!({"id":request["id"],"result":result})
                        .to_string()
                        .into(),
                ))
                .unwrap();
        }
        turns
    })));
    let mut run = RuntimeProviderRun::new(
        "accounting-run",
        &LaunchProviderRequest::new(
            "accounting-session",
            "codex",
            "codex",
            "default",
            selections[0],
        ),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "accounting-fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(endpoint),
        },
    );
    if resume {
        run.set_resume_state(ProviderResumeState::from_codex_thread_id(
            "confirmed-thread",
        ));
    }
    let registry = ProviderRunRuntimeRegistry::default();
    let binding = crate::provider::codex_runtime::initialize_codex_runtime(&run).unwrap();
    registry.insert_codex_runtime(run.id().into(), binding.state);
    let mut results = Vec::new();
    for (index, selection) in selections.iter().enumerate() {
        if index > 0 {
            execute_abort_command(&registry, run.clone()).unwrap();
        }
        run.set_model(*selection);
        execute_submit_command(
            &registry,
            run.clone(),
            PromptEnvelope::new("accounting task", "", Vec::new(), PromptManifest::current()),
            &format!("prompt-{index}"),
        )
        .unwrap();
        results.push(
            execute_output_poll_command(
                &ProviderNativeInteractionBridgeStore::default(),
                &registry,
                &run,
                Duration::ZERO,
            )
            .unwrap()
            .unwrap(),
        );
    }
    drop(registry);
    assert_eq!(server.0.take().unwrap().join().unwrap(), selections.len());
    results
}

#[test]
fn codex_batch_accounts_with_the_thread_start_reported_model() {
    let batch = batches(false, "gpt-6.1-sol", &["default"]).remove(0);
    assert_eq!(batch.resolved_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(batch.resolved_model_source, Some("codex/thread"));
    let usage = batch.resolved_usage.unwrap().turn_accounting.unwrap();
    assert_eq!(usage.input, Some(30));
    assert_eq!(usage.output, Some(7));
}

#[test]
fn codex_batch_accounts_with_the_thread_resume_reported_model() {
    let batch = batches(true, "gpt-6.1-sol", &["codex/gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.resolved_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(
        batch.resolved_usage.unwrap().accounting.unwrap().input,
        Some(30)
    );
}

#[test]
fn codex_batch_keeps_an_unreported_model_unavailable() {
    let batch = batches(false, "", &["gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.resolved_model, None);
    assert_eq!(batch.resolved_model_source, None);
    assert_eq!(
        batch.resolved_usage.unwrap().accounting.unwrap().input,
        Some(30)
    );
}

#[test]
fn codex_batch_does_not_reuse_confirmation_after_a_different_turn_selection() {
    let values = batches(
        false,
        "gpt-6.1-sol",
        &["default", "gpt-6.1-sol", "gpt-other", "default"],
    );
    assert_eq!(values[0].resolved_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[1].resolved_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[2].resolved_model, None);
    assert_eq!(values[3].resolved_model, None);
    assert!(values.iter().all(|batch| batch.resolved_usage.is_some()));
}
