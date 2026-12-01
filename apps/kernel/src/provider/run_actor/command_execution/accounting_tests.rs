use super::*;
use crate::prompt_assembly::PromptManifest;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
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
    batches_and_runs(resume, reported, selections).0
}

pub(crate) fn codex_accounting_runs_for_test() -> Vec<RuntimeProviderRun> {
    // Fresh threads have an observed zero baseline; a resumed thread without
    // earlier totals correctly leaves its first turn accounting unavailable.
    batches_and_runs(false, "gpt-6.1-sol", &["codex/gpt-6.1-sol"; 2]).1
}

fn batches_and_runs(
    resume: bool,
    reported: &str,
    selections: &[&str],
) -> (Vec<ProviderPromptSignalBatch>, Vec<RuntimeProviderRun>) {
    let worktree = crate::test_support::TestWorktree::new("codex-accounting-selection");
    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(worktree.path().join("history"));
    config.user_config_path = worktree.path().join("config.toml");
    config.user_config.history.operational.path =
        Some(worktree.path().join("history.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(worktree.path().join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(worktree.path().join("artifacts.db").display().to_string());
    config.user_config.state.path = Some(worktree.path().join("state.db").display().to_string());
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("ws://{}", listener.local_addr().unwrap());
    let reported = reported.to_string();
    let mut server = FixtureServer(Some(thread::spawn(move || {
        let mut ready = connection(&listener);
        let mut request = String::new();
        std::io::BufReader::new(&mut ready)
            .read_line(&mut request)
            .unwrap();
        assert!(request.starts_with("GET /readyz "));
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
                "thread/backgroundTerminals/clean" => {
                    assert_eq!(request["params"], json!({"threadId":"confirmed-thread"}));
                    json!({})
                }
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
        &LaunchProviderRequest::new(session.id(), "codex", "codex", "default", selections[0])
            .with_agent_id(agent.id()),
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
    let mut runs = Vec::new();
    let leased = crate::execution_lease::LeasedAgent::new(
        "leased".into(),
        "lease".into(),
        "home-agent".into(),
        "codex".into(),
        "default".into(),
        Some(selections[0].into()),
        None,
        None,
        None,
        session.id().into(),
        agent.id().into(),
        "attachment".into(),
    );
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
        let batch = execute_output_poll_command(
            &ProviderNativeInteractionBridgeStore::default(),
            &registry,
            &run,
            Duration::ZERO,
        )
        .unwrap()
        .unwrap();
        app.providers_mut().insert_run_for_test(run.clone());
        let preview = app
            .providers_mut()
            .preview_structured_output_metadata(run.id(), &batch)
            .unwrap();
        assert_eq!(
            preview.model(),
            *selection,
            "accounting metadata must preserve preview selection"
        );
        app.providers_mut()
            .apply_structured_output_metadata(run.id(), &batch)
            .unwrap();
        let mut applied = app.providers_mut().get_run(run.id()).unwrap();
        assert_eq!(
            applied.model(),
            *selection,
            "accounting metadata must preserve applied selection"
        );
        let prompt = crate::session::PromptQueueItem::new(
            format!("prompt-{index}"),
            "attachment",
            agent.id(),
            "task",
            crate::session::PromptStatus::Running,
        );
        if let Some(model) = batch.accounting_model.clone() {
            let identity = ProviderPromptSignalBatch {
                accounting_model: Some(model),
                ..Default::default()
            };
            assert!(crate::usage_accounting::record::should_record(&identity));
            crate::usage_accounting::record::provider_batch(
                &app.operational_history_store(),
                &applied,
                &agent,
                &prompt,
                &identity,
            )
            .unwrap();
        }
        assert!(crate::usage_accounting::record::should_record(&batch));
        crate::usage_accounting::record::provider_batch(
            &app.operational_history_store(),
            &applied,
            &agent,
            &prompt,
            &batch,
        )
        .unwrap();
        crate::app::RemoteLeaseRuntime::new(&mut app).bind_worker_turn_usage_for_test(
            &leased,
            prompt.id(),
            &mut applied,
        );
        assert_eq!(applied.model(), *selection);
        assert_eq!(
            applied.turn_accounting_model(),
            batch.accounting_model.as_deref().or(Some("unknown"))
        );
        assert_eq!(
            applied.usage().turn_accounting,
            batch.resolved_usage.unwrap().turn_accounting
        );
        // Exercise the real serialized sidecar passed to Home, preserving selection.
        runs.push(serde_json::from_value(serde_json::to_value(applied).unwrap()).unwrap());
        results.push(batch);
    }
    drop(registry);
    assert_eq!(server.0.take().unwrap().join().unwrap(), selections.len());
    (results, runs)
}

#[test]
fn codex_batch_accounts_with_the_thread_start_reported_model() {
    let batch = batches(false, "gpt-6.1-sol", &["default"]).remove(0);
    assert_eq!(batch.accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(batch.resolved_model, None);
    assert_eq!(batch.resolved_model_source, None);
    let usage = batch.resolved_usage.unwrap().turn_accounting.unwrap();
    assert_eq!(usage.input, Some(30));
    assert_eq!(usage.output, Some(7));
}

#[test]
fn codex_batch_accounts_with_the_thread_resume_reported_model() {
    let batch = batches(true, "gpt-6.1-sol", &["codex/gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(
        batch.resolved_usage.unwrap().accounting.unwrap().input,
        Some(30)
    );
    assert_eq!(batch.resolved_usage.unwrap().turn_accounting, None);
}

#[test]
fn codex_batch_keeps_an_unreported_model_unavailable() {
    let batch = batches(false, "", &["gpt-6.1-sol"]).remove(0);
    assert_eq!(batch.resolved_model, None);
    assert_eq!(batch.accounting_model, None);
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
    assert_eq!(values[0].accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[1].accounting_model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(values[2].accounting_model, None);
    assert_eq!(values[3].accounting_model, None);
    assert!(values.iter().all(|batch| batch.resolved_usage.is_some()));
}
