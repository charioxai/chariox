//! End-to-end kernel lifecycle test for a real signed `chariox.app.v2`
//! `runtime.engine: "node"` package running inside the OS-contained
//! `chariox-app-node-worker` + Node.js LTS process.
use super::*;
use crate::durable_state::app_publishers::AppPublisherMutation;
use chariox_app_package::{
    v2::{Build, ManifestV2, RequiredFeature, RuntimeV2},
    Capabilities, Limits as PackageLimits, Publisher, TrustedPublisher, Ui,
};
use chariox_app_runtime::{
    app_catalog::{Actor, CallerContext},
    publisher_trust::TrustDecision,
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::collections::BTreeMap;

fn resolve_node_binary() -> PathBuf {
    if let Some(explicit) = std::env::var_os("CHARIOX_NODE_BIN") {
        return PathBuf::from(explicit);
    }
    let path_var = std::env::var_os("PATH").expect("PATH must contain node");
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("node");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("node binary not found in PATH; set CHARIOX_NODE_BIN or install Node.js LTS");
}

fn resolve_node_worker_binary() -> PathBuf {
    if let Some(explicit) = std::env::var_os("CHARIOX_APP_NODE_WORKER_BIN") {
        return PathBuf::from(explicit);
    }
    let exe = std::env::current_exe().expect("current_exe");
    let target_profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("deps parent target dir");
    let candidate = target_profile_dir.join("chariox-app-node-worker");
    assert!(
        candidate.is_file(),
        "chariox-app-node-worker binary not found at {}; build it first with: cargo build -p chariox-app-node-worker",
        candidate.display()
    );
    candidate
}

fn stage_trusted_node_worker(scratch_dir: &Path) -> PathBuf {
    let source = resolve_node_worker_binary();
    let bin_dir = scratch_dir.join("worker-bin");
    fs::create_dir(&bin_dir).unwrap();
    fs::set_permissions(&bin_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let dest = bin_dir.join("chariox-app-node-worker");
    fs::copy(&source, &dest).expect("copy chariox-app-node-worker to trusted 0o500 path");
    // `NodeRuntime::open` enforces `trusted_runtime`: owner-only execute, non-writable (0o500).
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o500)).unwrap();
    dest
}

fn signed_node_v2_package() -> (Vec<u8>, TrustedPublisher) {
    let key = SigningKey::from_bytes(&[73; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example.node".into(),
        key_id: "dev-1".into(),
        public_key: key.verifying_key(),
    };
    let manifest = ManifestV2 {
        schema: "chariox.app.v2".into(),
        app_id: "com.example.node.todos".into(),
        version: "1.0.0".into(),
        display_name: Some("Node Todos".into()),
        icon: None,
        publisher: Publisher {
            id: publisher.publisher_id.clone(),
            key_id: publisher.key_id.clone(),
            name: "Node Test Publisher".into(),
        },
        app_contract_version: 2,
        resource_policy: "chariox.app.resources.v1".into(),
        world: None,
        broker_contract: Some("1.1.0".into()),
        required_features: vec![RequiredFeature::NodeV8],
        runtime: RuntimeV2::Node {
            entry: "runtime/index.mjs".into(),
        },
        build: Build {
            language: "javascript".into(),
            toolchain: "node-lts@24".into(),
            sdk_version: "0.1.0".into(),
        },
        ui: Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
        },
        tools: Some("schemas/tools.json".into()),
        events: None,
        actions: None,
        ui_actions: None,
        capabilities: Capabilities::default(),
        migrations: None,
        idempotent_tools: vec!["list".into()],
    };
    let tools = json!({
        "tools": [
            {
                "name": "add",
                "description": "Add a todo item",
                "inputSchema": {
                    "type": "object",
                    "required": ["title"],
                    "additionalProperties": false,
                    "properties": {
                        "title": { "type": "string" }
                    }
                },
                "outputSchema": {
                    "type": "object",
                    "required": ["items"],
                    "additionalProperties": false,
                    "properties": {
                        "items": {
                            "type": "array",
                            "items": { "type": "string" }
                        }
                    }
                }
            },
            {
                "name": "list",
                "description": "List todo items",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                },
                "outputSchema": {
                    "type": "object",
                    "required": ["items"],
                    "additionalProperties": false,
                    "properties": {
                        "items": {
                            "type": "array",
                            "items": { "type": "string" }
                        }
                    }
                }
            },
            {
                "name": "notify_check",
                "description": "Verify real kernel broker response for host.notify",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                },
                "outputSchema": {
                    "type": "object",
                    "required": ["code", "retryable"],
                    "additionalProperties": false,
                    "properties": {
                        "code": { "type": "string" },
                        "retryable": { "type": "boolean" }
                    }
                }
            }
        ]
    });
    let index_mjs = r#"
import registry from 'chariox:app/registry@1.0.0';
import state from 'chariox:app/state@1.0.0';
import host from 'chariox:app/host@1.0.0';
import log from 'chariox:app/log@1.0.0';

export const handlers = {
  register() {
    registry.tool('add');
    registry.tool('list');
    registry.tool('notify_check');
    registry.lifecycle('health_check');
    registry.lifecycle('startup');
  },
  async callTool(name, inputJson) {
    const input = JSON.parse(inputJson);
    if (name === 'add') {
      const existing = await state.get('items');
      const items = existing ? JSON.parse(existing.value) : [];
      items.push(input.title);
      await state.transact({
        schemaVersion: 0,
        checks: [{ key: 'items', version: existing ? existing.version : null }],
        writes: [{ tag: 'put', val: ['items', JSON.stringify(items)] }],
        occurrences: [],
        wakes: [],
      });
      log.write('info', 'added todo', JSON.stringify({ count: items.length }));
      return JSON.stringify({ items });
    }
    if (name === 'list') {
      const existing = await state.get('items');
      const items = existing ? JSON.parse(existing.value) : [];
      return JSON.stringify({ items });
    }
    if (name === 'notify_check') {
      try {
        await host.notify('Notice', 'Body');
        return JSON.stringify({ code: 'UNEXPECTED_OK', retryable: false });
      } catch (err) {
        return JSON.stringify({
          code: String(err?.code ?? 'UNKNOWN'),
          retryable: Boolean(err?.retryable),
        });
      }
    }
    throw { code: 'HANDLER_NOT_FOUND', message: name };
  },
  async deliverEvent() {
    return 'null';
  },
  async lifecycle(event) {
    if (event === 'health_check') return JSON.stringify({ status: 'ok' });
    if (event === 'startup') return JSON.stringify({ started: true });
    return null;
  },
  async deliverWake() {},
};
export default handlers;
"#;
    let files = BTreeMap::from([
        ("runtime/index.mjs".into(), index_mjs.as_bytes().to_vec()),
        (
            "ui/index.html".into(),
            b"<!doctype html><main>Node Todos</main>".to_vec(),
        ),
        (
            "schemas/tools.json".into(),
            serde_json::to_vec(&tools).unwrap(),
        ),
    ]);
    let bytes =
        chariox_app_package::v2::pack(&manifest, &files, &key, &[], &PackageLimits::default())
            .expect("pack node v2 app");
    (bytes, publisher)
}

#[test]
fn kernel_installs_starts_calls_tool_and_stops_contained_node_v2_app() {
    let scratch = Scratch::new();
    let worker_bin = stage_trusted_node_worker(&scratch.0);
    let node_bin = resolve_node_binary();
    // Preflight that `NodeRuntime::open` accepts our staged worker + node binary.
    chariox_app_runtime::worker_process::node::NodeRuntime::open(&worker_bin, &node_bin)
        .expect("NodeRuntime::open should accept staged 0o500 chariox-app-node-worker");
    let runtime = runtime();
    let store = scratch.store();
    let (bytes, publisher) = signed_node_v2_package();
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher,
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "node_v2_enroll".into(),
                    authority_ref: "kernel_test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();

    let control = AppControlService::new(store.clone());
    control
        .lifecycle()
        .fixture_node_runtime(worker_bin.clone(), node_bin);

    let (_, operation) = first_install::prepare(&control, &runtime, &bytes);
    first_install::approve(&store, &operation);
    control
        .lifecycle()
        .start_first_blocking("alice", "first_request", runtime.handle().clone())
        .unwrap();

    let id = &operation.token.installation_id;
    wait(|| {
        if let Ok(status) = store.first_app_install_status("alice", "first_request") {
            assert_ne!(
                status.phase,
                InstallPhase::Failed,
                "first install failed: {:?}",
                status.failure
            );
        }
        control.active_app_lease("alice", id).is_some()
    });
    assert_eq!(
        store
            .first_app_install_status("alice", "first_request")
            .unwrap()
            .phase,
        InstallPhase::Committed
    );
    assert_eq!(
        store.app_worker_status("alice", id).unwrap().unwrap().phase,
        WorkerPhase::Running
    );

    let lease = control.active_app_lease("alice", id).unwrap();
    let tool_name = |local: &str| -> String {
        lease
            .catalog()
            .app_catalog()
            .tools()
            .find(|spec| spec.local_name == local)
            .unwrap_or_else(|| panic!("tool {local} missing from catalog"))
            .name
            .clone()
    };
    let caller = CallerContext {
        actor: Actor::Agent("agent-1".into()),
        room_id: Some("room-1".into()),
        operation_id: "node-v2-add".into(),
        task_id: None,
        turn_id: None,
    };
    let budget = || AppOperationBudget::from_supervisor(|| false);

    let add_response = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("add"),
            json!({ "title": "ship contained node worker" }),
            caller.clone(),
            budget(),
        )
        .unwrap();
    let add_reply = runtime.block_on(add_response.receive()).unwrap();
    assert_eq!(
        store.accept_app_tool_reply(add_reply).unwrap(),
        json!({ "items": ["ship contained node worker"] })
    );

    let notify_response = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("notify_check"),
            json!({}),
            CallerContext {
                operation_id: "node-v2-notify".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    let notify_reply = runtime.block_on(notify_response.receive()).unwrap();
    assert_eq!(
        store.accept_app_tool_reply(notify_reply).unwrap(),
        json!({ "code": "METHOD_UNAVAILABLE", "retryable": false })
    );

    let list_response = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("list"),
            json!({}),
            CallerContext {
                operation_id: "node-v2-list".into(),
                ..caller
            },
            budget(),
        )
        .unwrap();
    let list_reply = runtime.block_on(list_response.receive()).unwrap();
    assert_eq!(
        store.accept_app_tool_reply(list_reply).unwrap(),
        json!({ "items": ["ship contained node worker"] })
    );

    control.lifecycle().stop_blocking("alice", id).unwrap();
    assert!(control.active_app_lease("alice", id).is_none());
    assert_eq!(
        store.app_worker_status("alice", id).unwrap().unwrap().phase,
        WorkerPhase::Stopped
    );
    control.lifecycle().shutdown_blocking().unwrap();
    let _ = fs::set_permissions(&worker_bin, fs::Permissions::from_mode(0o700));
}
