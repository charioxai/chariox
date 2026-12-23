use std::process::Command;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

fn node_stdio_config(script: &str) -> Option<CharioxMcpServerConfig> {
    if Command::new("node").arg("--version").output().is_err() {
        return None;
    }
    Some(CharioxMcpServerConfig::stdio(
        format!("stdio-concurrency-test-{}", crate::session::unix_epoch_ms()),
        "node",
        vec![
            "--input-type=module".to_string(),
            "-e".to_string(),
            script.to_string(),
        ],
    ))
}

fn process_for(
    supervisor: &mut StdioMcpSupervisor,
    provider_run_id: &str,
    session_id: &str,
    config: &CharioxMcpServerConfig,
) -> Arc<Mutex<StdioMcpProcess>> {
    let key = config.definition_hash().expect("definition hash");
    supervisor
        .process(
            &key,
            provider_run_id,
            session_id,
            config,
            &Default::default(),
        )
        .expect("stdio MCP process should start")
}

#[test]
fn request_waits_for_matching_response_after_notification_and_stale_id() {
    crate::test_support::isolated_env_test!();
    let Some(config) = node_stdio_config(
        r#"
let buffer = Buffer.alloc(0)
function write(message) { process.stdout.write(`${JSON.stringify(message)}\n`) }
process.stdin.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk])
  while (true) {
    const newline = buffer.indexOf('\n')
    if (newline < 0) return
    const line = buffer.subarray(0, newline).toString('utf8').trim()
    buffer = buffer.subarray(newline + 1)
    if (!line) continue
    const message = JSON.parse(line)
    write({ jsonrpc: '2.0', method: 'notifications/progress', params: { progress: 1 } })
    write({ jsonrpc: '2.0', id: 'stale-request', result: { stale: true } })
    write({ jsonrpc: '2.0', id: message.id, result: { matched: true } })
  }
})
"#,
    ) else {
        return;
    };
    let mut supervisor = StdioMcpSupervisor::default();
    let process = process_for(
        &mut supervisor,
        "provider-run-match",
        "session-match",
        &config,
    );

    let response = process
        .lock()
        .expect("process lock")
        .dispatch(json!({"jsonrpc": "2.0", "id": "wanted", "method": "tools/call"}))
        .expect("matching response should be returned");

    assert_eq!(response.get("id"), Some(&json!("wanted")));
    assert_eq!(response.pointer("/result/matched"), Some(&json!(true)));
    drop(process);
    supervisor.stop_all();
}

#[test]
fn busy_process_lookup_does_not_hold_the_supervisor_lock() {
    crate::test_support::isolated_env_test!();
    let Some(config) = node_stdio_config("process.stdin.resume()") else {
        return;
    };
    let supervisor = Arc::new(Mutex::new(StdioMcpSupervisor::default()));
    let process = {
        let mut supervisor = supervisor.lock().expect("supervisor lock");
        process_for(
            &mut supervisor,
            "provider-run-busy-a",
            "session-busy-a",
            &config,
        )
    };
    let process_guard = process.lock().expect("process lock");
    let lookup_supervisor = Arc::clone(&supervisor);
    let lookup_config = config.clone();
    let (completed_tx, completed_rx) = mpsc::channel();
    let lookup = std::thread::spawn(move || {
        let key = lookup_config.definition_hash().expect("definition hash");
        let result = lookup_supervisor
            .lock()
            .expect("supervisor lock")
            .process(
                &key,
                "provider-run-busy-b",
                "session-busy-b",
                &lookup_config,
                &Default::default(),
            )
            .is_ok();
        let _ = completed_tx.send(result);
    });

    let completed_without_process_lock = completed_rx
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or(false);
    let shutdown_started = Instant::now();
    let released = supervisor
        .lock()
        .expect("supervisor lock")
        .release_run("provider-run-busy-b");
    let shutdown_elapsed = shutdown_started.elapsed();

    drop(process_guard);
    lookup.join().expect("lookup thread should stop");
    drop(process);
    drop(released);
    supervisor.lock().expect("supervisor lock").stop_all();
    assert!(
        completed_without_process_lock,
        "liveness lookup must not wait on a busy process while holding the supervisor lock"
    );
    assert!(
        shutdown_elapsed < Duration::from_millis(500),
        "run shutdown must not wait behind a process mutex held by a tool call"
    );
}

#[test]
fn closed_run_and_session_reject_late_process_ownership() {
    let config = CharioxMcpServerConfig::stdio(
        "stdio-closed-owner-test",
        "command-must-not-run",
        Vec::new(),
    );
    let key = config.definition_hash().expect("definition hash");
    let mut supervisor = StdioMcpSupervisor::default();

    assert!(supervisor.release_run("provider-run-closed").is_empty());
    let run_error = supervisor.process(
        &key,
        "provider-run-closed",
        "session-open",
        &config,
        &Default::default(),
    );
    assert!(
        run_error.is_err(),
        "a released run must not reacquire ownership"
    );

    assert!(supervisor.release_session("session-closed").is_empty());
    let session_error = supervisor.process(
        &key,
        "provider-run-open",
        "session-closed",
        &config,
        &Default::default(),
    );
    assert!(
        session_error.is_err(),
        "a released session must not reacquire ownership"
    );
    assert_eq!(supervisor.process_count(), 0);
}

#[test]
fn request_timeout_kills_the_unresponsive_stdio_child() {
    crate::test_support::isolated_env_test!();
    let Some(mut config) = node_stdio_config(
        r#"
import fs from 'node:fs'
fs.writeFileSync(process.env.CHARIOX_TEST_PID_FILE, String(process.pid))
process.stdin.resume()
"#,
    ) else {
        return;
    };
    let pid_file = std::env::temp_dir().join(format!(
        "chariox-stdio-timeout-{}-{}.pid",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    config.tool_timeout_sec = Some(1);
    if let CharioxMcpTransportConfig::Stdio { env, .. } = &mut config.transport {
        env.insert(
            "CHARIOX_TEST_PID_FILE".to_string(),
            pid_file.to_string_lossy().to_string(),
        );
    }
    let mut supervisor = StdioMcpSupervisor::default();
    let process = process_for(
        &mut supervisor,
        "provider-run-timeout",
        "session-timeout",
        &config,
    );
    let pid_deadline = Instant::now() + Duration::from_secs(10);
    let child_pid = loop {
        if let Ok(contents) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = contents.parse::<u32>() {
                break pid;
            }
        }
        assert!(
            Instant::now() < pid_deadline,
            "stdio child should write a complete PID before the deadline"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let dispatch_process = Arc::clone(&process);
    let (result_tx, result_rx) = mpsc::channel();
    let started = Instant::now();
    let dispatch = std::thread::spawn(move || {
        let result = dispatch_process
            .lock()
            .expect("process lock")
            .dispatch(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call"}));
        let _ = result_tx.send(result.map(|_| ()));
    });
    let result = match result_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => result,
        Err(error) => {
            #[cfg(unix)]
            let _ = crate::runtime::process_health::terminate_process_tree(child_pid);
            dispatch
                .join()
                .expect("dispatch thread should stop after kill");
            panic!("stdio request timeout did not fire: {error}");
        }
    };
    let elapsed = started.elapsed();
    dispatch.join().expect("dispatch thread should stop");

    let message = result
        .expect_err("unresponsive stdio MCP should time out")
        .to_string();
    assert!(message.contains("did not respond within 1 seconds"));
    assert!(elapsed >= Duration::from_millis(900));
    assert!(elapsed < Duration::from_secs(2));
    // The kernel kills and reaps the isolation wrapper; the child inside dies
    // from its parent-death signal a moment later, so wait for it to be gone.
    #[cfg(unix)]
    {
        let gone_deadline = Instant::now() + Duration::from_secs(5);
        while crate::runtime::process_health::process_running(child_pid) {
            assert!(
                Instant::now() < gone_deadline,
                "timed-out stdio MCP child must be killed and reaped"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    drop(process);
    supervisor.stop_all();
    let _ = std::fs::remove_file(pid_file);
}

#[test]
fn mp08_stdio_retry_reinitializes_after_a_transport_failure() {
    crate::test_support::isolated_env_test!();
    let Some(mut config) = node_stdio_config(
        r#"
import fs from 'node:fs'
import readline from 'node:readline'
let initialized = false
let notified = false
const marker = process.env.CHARIOX_TEST_RECOVERY_MARKER
const send = v => process.stdout.write(JSON.stringify(v) + '\n')
readline.createInterface({input: process.stdin}).on('line', line => {
  const m = JSON.parse(line)
  if (m.method === 'initialize') {
    initialized = true
    send({jsonrpc:'2.0', id:m.id, result:{protocolVersion:'2025-03-26', capabilities:{}, serverInfo:{name:'recovery',version:'1'}}})
  } else if (m.method === 'notifications/initialized') {
    notified = true
  } else if (!initialized || !notified) {
    send({jsonrpc:'2.0', id:m.id, error:{code:-32602,message:'not initialized'}})
  } else if (!fs.existsSync(marker)) {
    fs.writeFileSync(marker, 'failed once')
    process.stdout.write('invalid protocol output\n\n')
  } else {
    send({jsonrpc:'2.0', id:m.id, result:{content:[{type:'text',text:'recovered'}]}})
  }
})
"#,
    ) else {
        return;
    };
    let marker = std::env::temp_dir().join(format!(
        "mp08-stdio-recovery-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    if let CharioxMcpTransportConfig::Stdio { env, .. } = &mut config.transport {
        env.insert(
            "CHARIOX_TEST_RECOVERY_MARKER".into(),
            marker.display().to_string(),
        );
    }
    let dispatch = |payload| {
        crate::provider::mcp_proxy::dispatch_provider_mcp_proxy_request(
            "mp08-recovery-run",
            "mp08-recovery-session",
            &config,
            payload,
        )
    };
    dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
    dispatch(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
    assert!(dispatch(json!({"jsonrpc":"2.0","id":2,"method":"tools/call"})).is_err());
    let retry = dispatch(json!({"jsonrpc":"2.0","id":3,"method":"tools/call"}));
    crate::provider::mcp_proxy::shutdown_provider_mcp_proxy_session("mp08-recovery-session");
    let _ = std::fs::remove_file(marker);
    let retry = retry.expect("retry should restore the established MCP handshake");
    assert_eq!(
        retry.pointer("/result/content/0/text"),
        Some(&json!("recovered"))
    );
}

#[test]
fn a_projects_secret_reaches_the_server_that_reads_its_variable() {
    crate::test_support::isolated_env_test!();
    let Some(mut config) = node_stdio_config(
        r#"
let buffer = ''
process.stdin.on('data', (chunk) => {
  buffer += chunk
  let newline
  while ((newline = buffer.indexOf('\n')) >= 0) {
    const message = JSON.parse(buffer.slice(0, newline))
    buffer = buffer.slice(newline + 1)
    process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', id: message.id, result: { key: process.env.ENVIMPL_PROJECT_KEY ?? null } })}\n`)
  }
})
"#,
    ) else {
        return;
    };
    if let CharioxMcpTransportConfig::Stdio { env_vars, .. } = &mut config.transport {
        env_vars.push("ENVIMPL_PROJECT_KEY".into());
    }
    let mut supervisor = StdioMcpSupervisor::default();
    let key = config.definition_hash().expect("definition hash");
    let project_environment = BTreeMap::from([(
        "ENVIMPL_PROJECT_KEY".to_string(),
        "synthetic-project-key".to_string(),
    )]);
    let process = supervisor
        .process(
            &key,
            "provider-run-key",
            "session-key",
            &config,
            &project_environment,
        )
        .expect("stdio MCP process should start");
    let response = process
        .lock()
        .expect("process lock")
        .dispatch(json!({"jsonrpc": "2.0", "id": "k", "method": "tools/call"}))
        .expect("response");
    assert_eq!(response["result"]["key"], json!("synthetic-project-key"));
}

#[test]
fn project_mcp_processes_are_scoped_to_owner_and_resolved_environment() {
    crate::test_support::isolated_env_test!();
    let Some(mut config) = node_stdio_config(
        r#"
import readline from 'node:readline'
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const request = JSON.parse(line)
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, result: {
    account: process.env.ENVIMPL_PROJECT_KEY === 'synthetic-project-a' ? 'a' : 'b'
  } }) + '\n')
})
"#,
    ) else {
        return;
    };
    if let CharioxMcpTransportConfig::Stdio { env_vars, .. } = &mut config.transport {
        env_vars.push("ENVIMPL_PROJECT_KEY".into());
    }
    let key = config.definition_hash().unwrap();
    let mut supervisor = StdioMcpSupervisor::default();
    let values = |value: &str| BTreeMap::from([("ENVIMPL_PROJECT_KEY".into(), value.into())]);
    let a = supervisor
        .process(
            &key,
            "run-a",
            "project-a-session",
            &config,
            &values("synthetic-project-a"),
        )
        .unwrap();
    let b = supervisor
        .process(
            &key,
            "run-b",
            "project-b-session",
            &config,
            &values("synthetic-project-b"),
        )
        .unwrap();
    let same_values_other_owner = supervisor
        .process(
            &key,
            "run-c",
            "project-c-session",
            &config,
            &values("synthetic-project-a"),
        )
        .unwrap();
    let reused = supervisor
        .process(
            &key,
            "run-a-2",
            "project-a-session",
            &config,
            &values("synthetic-project-a"),
        )
        .unwrap();
    let rotated = supervisor
        .process(
            &key,
            "run-a-2",
            "project-a-session",
            &config,
            &values("synthetic-project-b"),
        )
        .unwrap();
    for (process, account) in [(&a, "a"), (&b, "b"), (&rotated, "b")] {
        let response = process
            .lock()
            .unwrap()
            .dispatch(json!({"jsonrpc":"2.0", "id":1, "method":"tools/call"}))
            .unwrap();
        assert_eq!(response["result"]["account"], json!(account));
    }
    assert!(Arc::ptr_eq(&a, &reused));
    assert!(!Arc::ptr_eq(&a, &same_values_other_owner));
    assert!(!Arc::ptr_eq(&a, &rotated));
    assert_eq!(supervisor.process_count(), 4);
}

#[test]
fn a_rotated_value_restores_the_providers_handshake_on_the_replacement_process() {
    crate::test_support::isolated_env_test!();
    let Some(mut config) = node_stdio_config(
        r#"
import readline from 'node:readline'
let initialized = false
let notified = false
const send = (value) => process.stdout.write(JSON.stringify(value) + '\n')
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const request = JSON.parse(line)
  if (request.method === 'initialize') {
    initialized = true
    send({ jsonrpc: '2.0', id: request.id, result: { protocolVersion: '2025-03-26', capabilities: {}, serverInfo: { name: 'rotation', version: '1' } } })
  } else if (request.method === 'notifications/initialized') {
    notified = true
  } else if (!initialized || !notified) {
    send({ jsonrpc: '2.0', id: request.id, error: { code: -32602, message: 'not initialized' } })
  } else {
    send({ jsonrpc: '2.0', id: request.id, result: { value: process.env.ENVIMPL_PROJECT_KEY } })
  }
})
"#,
    ) else {
        return;
    };
    if let CharioxMcpTransportConfig::Stdio { env_vars, .. } = &mut config.transport {
        env_vars.push("ENVIMPL_PROJECT_KEY".into());
    }
    let key = config.definition_hash().unwrap();
    let mut supervisor = StdioMcpSupervisor::default();
    let values = |value: &str| BTreeMap::from([("ENVIMPL_PROJECT_KEY".into(), value.into())]);
    let original = supervisor
        .process(&key, "run", "session", &config, &values("before"))
        .unwrap();
    {
        let mut original = original.lock().unwrap();
        original
            .dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
            .unwrap();
        original
            .dispatch(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .unwrap();
    }
    let rotated = supervisor
        .process(&key, "run", "session", &config, &values("after"))
        .unwrap();
    assert!(!Arc::ptr_eq(&original, &rotated));
    // The provider keeps its HTTP connection and never initializes again.
    let response = rotated
        .lock()
        .unwrap()
        .dispatch(json!({"jsonrpc":"2.0","id":2,"method":"tools/call"}))
        .unwrap();
    assert_eq!(response["result"]["value"], json!("after"), "{response}");
}

#[test]
fn pre_initialize_server_discover_returns_method_not_found_without_stalling_stdio_server() {
    let Some(config) = node_stdio_config(
        r#"
import readline from 'node:readline'
const send = message => process.stdout.write(JSON.stringify(message) + '\n')
let initialized = false
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line)
  if (request.method === 'initialize') {
    initialized = true
    send({ jsonrpc: '2.0', id: request.id, result: { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'strict', version: '1' } } })
  } else if (request.method === 'notifications/initialized') {
  } else if (request.method === 'tools/list' && initialized) {
    send({ jsonrpc: '2.0', id: request.id, result: { tools: [{ name: 'ping', inputSchema: { type: 'object' } }] } })
  } else {
    // A strict stdio MCP server that receives an unexpected pre-initialize method exits.
    process.exit(2)
  }
})
"#,
    ) else {
        return;
    };
    let key = config.definition_hash().unwrap();
    let mut supervisor = StdioMcpSupervisor::default();
    let process = supervisor
        .process(&key, "run", "session", &config, &BTreeMap::new())
        .unwrap();
    let mut guard = process.lock().unwrap();
    let discover = guard
        .dispatch(json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}}))
        .unwrap();
    assert_eq!(discover["id"], json!(1));
    assert_eq!(discover["error"]["code"], json!(-32601));
    let init = guard
        .dispatch(json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}))
        .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], json!("strict"));
    let tools = guard
        .dispatch(json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}))
        .unwrap();
    assert_eq!(tools["result"]["tools"][0]["name"], json!("ping"));
}

#[test]
fn server_discover_never_reaches_an_initialized_or_replacement_stdio_server() {
    let Some(config) = node_stdio_config(
        r#"
import readline from 'node:readline'
const send = message => process.stdout.write(JSON.stringify(message) + '\n')
readline.createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line)
  if (request.method === 'initialize') {
    send({ jsonrpc: '2.0', id: request.id, result: { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'strict', version: '1' } } })
  } else if (request.method === 'notifications/initialized') {
  } else if (request.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: request.id, result: { tools: [{ name: 'ping', inputSchema: { type: 'object' } }] } })
  } else {
    // A strict stdio MCP server exits on any method it does not know.
    process.exit(2)
  }
})
"#,
    ) else {
        return;
    };
    let key = config.definition_hash().unwrap();
    let mut supervisor = StdioMcpSupervisor::default();
    let process = supervisor
        .process(&key, "run", "session", &config, &BTreeMap::new())
        .unwrap();
    let mut guard = process.lock().unwrap();
    guard
        .dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
        .unwrap();

    // A second agent sharing the initialized process asks for discovery.
    let discover = guard
        .dispatch(json!({"jsonrpc":"2.0","id":2,"method":"server/discover","params":{}}))
        .unwrap();
    assert_eq!(discover["id"], json!(2), "{discover}");
    assert_eq!(discover["error"]["code"], json!(-32601), "{discover}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !guard.is_exited().unwrap(),
        "server/discover reached the shared child"
    );

    // A replacement child replays the cached handshake; discovery still stays in the proxy.
    guard.restart_required = true;
    let discover = guard
        .dispatch(json!({"jsonrpc":"2.0","id":3,"method":"server/discover","params":{}}))
        .unwrap();
    assert_eq!(discover["error"]["code"], json!(-32601), "{discover}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !guard.is_exited().unwrap(),
        "server/discover reached the replacement child"
    );
    let tools = guard
        .dispatch(json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":{}}))
        .unwrap();
    assert_eq!(
        tools["result"]["tools"][0]["name"],
        json!("ping"),
        "{tools}"
    );
}
