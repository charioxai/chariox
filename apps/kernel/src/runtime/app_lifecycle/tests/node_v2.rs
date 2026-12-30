// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
    fs::copy(&source, &dest).expect("copy chariox-app-node-worker to trusted 0o555 path");
    // Standard releases stage `chariox-app-node-worker` mode 0555 beside `chariox-kernel`,
    // without a sibling `node` executable.
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o555)).unwrap();
    dest
}

/// The built App worker, staged under `dir`, and the Node.js a release would find for it.
pub(crate) fn trusted_node_runtime(dir: &Path) -> (PathBuf, PathBuf) {
    let worker = stage_trusted_node_worker(dir);
    let node = chariox_app_runtime::worker_process::node::NodeRuntime::open_beside_dir(
        worker.parent().unwrap(),
        None,
        std::env::var_os("PATH").as_deref(),
    )
    .expect("a supported Node.js on PATH")
    .node_binary()
    .to_path_buf();
    (worker, node)
}

fn one_group(actions: &[&str]) -> Vec<chariox_app_package::v2::AgentActionGroup> {
    vec![chariox_app_package::v2::AgentActionGroup {
        id: "all".into(),
        name: "Use this App".into(),
        does: chariox_app_package::v2::ActionDoes::Change,
        labels: Default::default(),
        per: Vec::new(),
        actions: actions.iter().map(|name| name.to_string()).collect(),
    }]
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
        app_contract_version: chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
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
        ui: Some(Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            links: Default::default(),
            window_mode: Default::default(),
        }),
        tools: Some("schemas/tools.json".into()),
        events: None,
        actions: None,
        ui_actions: None,
        agent_actions: one_group(&["add", "list", "host_check"]),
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
                "name": "host_check",
                "description": "Verify kernel-backed host surface and absence of unbacked notify",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                },
                "outputSchema": {
                    "type": "object",
                    "required": ["hasNotify", "linkState"],
                    "additionalProperties": false,
                    "properties": {
                        "hasNotify": { "type": "boolean" },
                        "linkState": { "type": "string" }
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
    registry.tool('host_check');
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
    if (name === 'host_check') {
      const offer = await host.openLink('https://example.com');
      return JSON.stringify({
        hasNotify: typeof host.notify !== 'undefined',
        linkState: offer.state,
      });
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
    crate::test_support::isolated_env_test!();
    let scratch = Scratch::new();
    let worker_bin = stage_trusted_node_worker(&scratch.0);
    let bin_dir = worker_bin.parent().unwrap();
    // Standard release discovery: bin/ contains only chariox-app-node-worker (0555)
    // with no sibling `node` binary and no CHARIOX_NODE_BIN override; NodeRuntime
    // discovers supported Node.js LTS (>= v22) from PATH.
    let discovered = chariox_app_runtime::worker_process::node::NodeRuntime::open_beside_dir(
        bin_dir,
        None,
        std::env::var_os("PATH").as_deref(),
    )
    .expect("NodeRuntime::open_beside_dir should discover supported Node LTS on PATH");
    let node_bin = discovered.node_binary().to_path_buf();
    // An agent call opens the link immediately. Record the host invocation
    // without depending on a desktop or starting a real browser.
    let opener = scratch.0.join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    let opened = scratch.0.join("opened");
    fs::write(
        &opener,
        "#!/bin/sh\nprintf '%s' \"$1\" >> \"$OPENED_LINK\"\n",
    )
    .unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("OPENED_LINK", &opened);
    std::env::set_var("DISPLAY", ":test");
    std::env::set_var("PATH", &scratch.0);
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
    control.fixture_node_runtime(worker_bin.clone(), node_bin);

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

    let host_response = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("host_check"),
            json!({}),
            CallerContext {
                operation_id: "node-v2-host-check".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    let host_reply = runtime.block_on(host_response.receive()).unwrap();
    assert_eq!(
        store.accept_app_tool_reply(host_reply).unwrap(),
        json!({ "hasNotify": false, "linkState": "accepted" })
    );
    assert_eq!(fs::read_to_string(opened).unwrap(), "https://example.com");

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

#[test]
fn node_v2_app_exercises_brokered_folders_and_harnesses_with_revocation() {
    crate::test_support::isolated_env_test!();
    let scratch = Scratch::new();
    let worker_bin = stage_trusted_node_worker(&scratch.0);
    let bin_dir = worker_bin.parent().unwrap();
    let discovered = chariox_app_runtime::worker_process::node::NodeRuntime::open_beside_dir(
        bin_dir,
        None,
        std::env::var_os("PATH").as_deref(),
    )
    .expect("NodeRuntime::open_beside_dir should discover supported Node LTS on PATH");
    let node_bin = discovered.node_binary().to_path_buf();

    // Fake official codex CLI placed under scratch dir (pointed to by CHARIOX_CODEX_BIN)
    // so Landlock allows executing it while remaining confined to the approved folder / app_data.
    let fake_codex = scratch.0.join("fake-codex.sh");
    fs::write(
        &fake_codex,
        "#!/bin/sh\n\
         case \"$1\" in\n\
           read)\n\
             cat \"$2\"\n\
             ;;\n\
           write)\n\
             printf '%s' \"$3\" > \"$2\"\n\
             printf 'wrote:%s' \"$2\"\n\
             ;;\n\
           sleep)\n\
             printf 'ready\\n'\n\
             sleep 30\n\
             ;;\n\
           *)\n\
             printf 'codex-ok:%s' \"$1\"\n\
             ;;\n\
         esac\n",
    )
    .unwrap();
    fs::set_permissions(&fake_codex, fs::Permissions::from_mode(0o755)).unwrap();

    struct RestoreEnv(Option<std::ffi::OsString>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var("CHARIOX_CODEX_BIN", v),
                None => std::env::remove_var("CHARIOX_CODEX_BIN"),
            }
        }
    }
    let _restore_codex = RestoreEnv(std::env::var_os("CHARIOX_CODEX_BIN"));
    std::env::set_var("CHARIOX_CODEX_BIN", &fake_codex);

    let key = SigningKey::from_bytes(&[74; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example.harnesses".into(),
        key_id: "dev-1".into(),
        public_key: key.verifying_key(),
    };
    let manifest = ManifestV2 {
        schema: "chariox.app.v2".into(),
        app_id: "com.example.harnesses.app".into(),
        version: "1.0.0".into(),
        display_name: Some("Harnesses & Folders".into()),
        icon: None,
        publisher: Publisher {
            id: publisher.publisher_id.clone(),
            key_id: publisher.key_id.clone(),
            name: "Harness Test Publisher".into(),
        },
        app_contract_version: chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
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
        ui: Some(Ui {
            entry: "ui/index.html".into(),
            agent_panel: None,
            links: Default::default(),
            window_mode: Default::default(),
        }),
        tools: Some("schemas/tools.json".into()),
        events: None,
        actions: None,
        ui_actions: None,
        agent_actions: one_group(&[
            "folder_ops",
            "harness_ops",
            "launch_sleep",
            "wait_run",
            "check_revoked",
        ]),
        capabilities: Capabilities {
            external_files: vec![chariox_app_package::ExternalFileAccess::UserFolder],
            harnesses: Some(chariox_app_package::HarnessAccess {
                scope: chariox_app_package::HarnessScope::ApprovedFolders,
                providers: vec!["codex".into()],
            }),
            ..Capabilities::default()
        },
        migrations: None,
        idempotent_tools: vec![],
    };
    let tools = json!({
        "tools": [
            {
                "name": "folder_ops",
                "description": "Exercise brokered folder ops",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "rwGrantId": { "type": "string" },
                        "roGrantId": { "type": "string" }
                    },
                    "required": ["rwGrantId", "roGrantId"],
                    "additionalProperties": false
                },
                "outputSchema": { "type": "object" }
            },
            {
                "name": "harness_ops",
                "description": "Exercise brokered harness ops",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "rwGrantId": { "type": "string" },
                        "roGrantId": { "type": "string" }
                    },
                    "required": ["rwGrantId", "roGrantId"],
                    "additionalProperties": false
                },
                "outputSchema": { "type": "object" }
            },
            {
                "name": "launch_sleep",
                "description": "Launch long-running harness",
                "inputSchema": {
                    "type": "object",
                    "properties": { "grantId": { "type": "string" } },
                    "required": ["grantId"],
                    "additionalProperties": false
                },
                "outputSchema": { "type": "object" }
            },
            {
                "name": "wait_run",
                "description": "Wait for harness run",
                "inputSchema": {
                    "type": "object",
                    "properties": { "runId": { "type": "string" } },
                    "required": ["runId"],
                    "additionalProperties": false
                },
                "outputSchema": { "type": "object" }
            },
            {
                "name": "check_revoked",
                "description": "Verify revoked grant refuses folder and harness calls",
                "inputSchema": {
                    "type": "object",
                    "properties": { "grantId": { "type": "string" } },
                    "required": ["grantId"],
                    "additionalProperties": false
                },
                "outputSchema": { "type": "object" }
            }
        ]
    });
    let index_mjs = r#"
import registry from 'chariox:app/registry@1.0.0';
import folders from 'chariox:app/folders@1.1.0';
import harnesses from 'chariox:app/harnesses@1.1.0';

async function captureErr(fn) {
  try {
    await fn();
    return null;
  } catch (err) {
    return err?.code ?? String(err);
  }
}

export const handlers = {
  register() {
    registry.tool('folder_ops');
    registry.tool('harness_ops');
    registry.tool('launch_sleep');
    registry.tool('wait_run');
    registry.tool('check_revoked');
    registry.lifecycle('health_check');
    registry.lifecycle('startup');
  },
  async callTool(name, inputJson) {
    const input = JSON.parse(inputJson);
    if (name === 'folder_ops') {
      const initial = await folders.list(input.rwGrantId, '');
      const readme = await folders.readText(input.rwGrantId, 'readme.txt');
      await folders.write(input.rwGrantId, 'notes/created.txt', 'hello-from-broker');
      const created = await folders.readText(input.rwGrantId, 'notes/created.txt');
      await folders.remove(input.rwGrantId, 'notes/created.txt');
      const roWriteErr = await captureErr(() => folders.write(input.roGrantId, 'nope.txt', 'x'));
      const escapeErr = await captureErr(() => folders.readText(input.rwGrantId, '../escape.txt'));
      return JSON.stringify({
        initialNames: initial.map((e) => e.name).sort(),
        readme,
        created,
        roWriteErr,
        escapeErr,
      });
    }
    if (name === 'harness_ops') {
      const appDataOut = await harnesses.run({
        provider: 'codex',
        scope: 'app_data',
        args: ['write', 'app-note.txt', 'inside-app-data'],
      });
      const appDataRead = await harnesses.run({
        provider: 'codex',
        scope: 'app_data',
        args: ['read', 'app-note.txt'],
      });
      const forbiddenGrant = await captureErr(() => harnesses.run({
        provider: 'codex',
        scope: 'app_data',
        grantId: input.rwGrantId,
        args: ['ping'],
      }));
      const badProvider = await captureErr(() => harnesses.run({
        provider: 'claude',
        scope: 'app_data',
        args: ['ping'],
      }));
      const roWriteHarness = await captureErr(() => harnesses.run({
        provider: 'codex',
        scope: 'approved_folders',
        grantId: input.roGrantId,
        requiresWrite: true,
        args: ['ping'],
      }));
      const folderRead = await harnesses.run({
        provider: 'codex',
        scope: 'approved_folders',
        grantId: input.rwGrantId,
        args: ['read', 'readme.txt'],
      });
      const folderWrite = await harnesses.run({
        provider: 'codex',
        scope: 'approved_folders',
        grantId: input.rwGrantId,
        requiresWrite: true,
        args: ['write', 'from-harness.txt', 'harness-wrote-this'],
      });
      return JSON.stringify({
        appDataExit: appDataOut.exitCode,
        appDataRead: appDataRead.stdout,
        forbiddenGrant,
        badProvider,
        roWriteHarness,
        folderRead: folderRead.stdout,
        folderWriteExit: folderWrite.exitCode,
      });
    }
    if (name === 'launch_sleep') {
      const handle = await harnesses.launch({
        provider: 'codex',
        scope: 'approved_folders',
        grantId: input.grantId,
        args: ['sleep'],
      });
      return JSON.stringify(handle);
    }
    if (name === 'wait_run') {
      const out = await harnesses.wait(input.runId);
      return JSON.stringify(out);
    }
    if (name === 'check_revoked') {
      const listErr = await captureErr(() => folders.list(input.grantId, ''));
      const harnessErr = await captureErr(() => harnesses.launch({
        provider: 'codex',
        scope: 'approved_folders',
        grantId: input.grantId,
        args: ['ping'],
      }));
      return JSON.stringify({ listErr, harnessErr });
    }
    throw { code: 'HANDLER_NOT_FOUND', message: name };
  },
  async deliverEvent() { return 'null'; },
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
            b"<!doctype html><main>Harnesses</main>".to_vec(),
        ),
        (
            "schemas/tools.json".into(),
            serde_json::to_vec(&tools).unwrap(),
        ),
    ]);
    let bytes =
        chariox_app_package::v2::pack(&manifest, &files, &key, &[], &PackageLimits::default())
            .expect("pack harness node v2 app");

    let runtime = runtime();
    let store = scratch.store();
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher,
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "node_v2_harness_enroll".into(),
                    authority_ref: "kernel_test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();

    let control = AppControlService::new(store.clone());
    control.fixture_node_runtime(worker_bin.clone(), node_bin);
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

    let rw_dir = scratch.0.join("approved-rw");
    let ro_dir = scratch.0.join("approved-ro");
    fs::create_dir(&rw_dir).unwrap();
    fs::create_dir(&ro_dir).unwrap();
    fs::write(rw_dir.join("readme.txt"), "approved-folder-secret").unwrap();
    fs::write(ro_dir.join("ro.txt"), "read-only-data").unwrap();

    let rw_grant = control
        .folder_grants()
        .grant_folder(
            "alice",
            id,
            None,
            rw_dir.to_str().unwrap(),
            crate::local::AppFolderAccessMode::ReadWrite,
            10,
        )
        .unwrap();
    let ro_grant = control
        .folder_grants()
        .grant_folder(
            "alice",
            id,
            None,
            ro_dir.to_str().unwrap(),
            crate::local::AppFolderAccessMode::ReadOnly,
            11,
        )
        .unwrap();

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
        operation_id: "r933".into(),
        task_id: None,
        turn_id: None,
    };
    let budget = || AppOperationBudget::from_supervisor(|| false);

    // 1. Folder fs broker cell
    let folder_resp = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("folder_ops"),
            json!({ "rwGrantId": rw_grant.grant_id, "roGrantId": ro_grant.grant_id }),
            CallerContext {
                operation_id: "r933-folder".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    let folder_out = store
        .accept_app_tool_reply(runtime.block_on(folder_resp.receive()).unwrap())
        .unwrap();
    assert_eq!(folder_out["initialNames"], json!(["readme.txt"]));
    assert_eq!(folder_out["readme"], json!("approved-folder-secret"));
    assert_eq!(folder_out["created"], json!("hello-from-broker"));
    assert_eq!(folder_out["roWriteErr"], json!("READ_ONLY_GRANT"));
    assert_eq!(folder_out["escapeErr"], json!("INVALID_PATH"));
    assert!(!rw_dir.join("notes/created.txt").exists());

    // 2. Harness app_data + approved_folders cell
    let harness_resp = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(15)).unwrap(),
            &tool_name("harness_ops"),
            json!({ "rwGrantId": rw_grant.grant_id, "roGrantId": ro_grant.grant_id }),
            CallerContext {
                operation_id: "r933-harness".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    let harness_out = store
        .accept_app_tool_reply(runtime.block_on(harness_resp.receive()).unwrap())
        .unwrap();
    assert_eq!(harness_out["appDataExit"], json!(0));
    assert_eq!(harness_out["appDataRead"], json!("inside-app-data"));
    assert_eq!(harness_out["forbiddenGrant"], json!("FORBIDDEN_SCOPE"));
    assert_eq!(harness_out["badProvider"], json!("PROVIDER_NOT_ALLOWED"));
    assert_eq!(harness_out["roWriteHarness"], json!("READ_ONLY_GRANT"));
    assert_eq!(harness_out["folderRead"], json!("approved-folder-secret"));
    assert_eq!(harness_out["folderWriteExit"], json!(0));
    assert_eq!(
        fs::read_to_string(rw_dir.join("from-harness.txt")).unwrap(),
        "harness-wrote-this"
    );

    // 3. Live revocation terminates running harness and blocks subsequent calls
    let sleep_resp = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("launch_sleep"),
            json!({ "grantId": rw_grant.grant_id }),
            CallerContext {
                operation_id: "r933-sleep".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    let sleep_handle = store
        .accept_app_tool_reply(runtime.block_on(sleep_resp.receive()).unwrap())
        .unwrap();
    let run_id = sleep_handle["runId"].as_str().unwrap().to_string();

    // Start waiting in background while owner revokes the folder grant
    let wait_resp = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(15)).unwrap(),
            &tool_name("wait_run"),
            json!({ "runId": run_id }),
            CallerContext {
                operation_id: "r933-wait".into(),
                ..caller.clone()
            },
            budget(),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    control
        .folder_grants()
        .revoke_grant("alice", id, &rw_grant.grant_id)
        .unwrap();
    let wait_out = store
        .accept_app_tool_reply(runtime.block_on(wait_resp.receive()).unwrap())
        .unwrap();
    assert_eq!(wait_out["terminatedByRevocation"], json!(true));

    let revoked_resp = store
        .enqueue_app_tool(
            lease.reserve_call(Duration::from_secs(10)).unwrap(),
            &tool_name("check_revoked"),
            json!({ "grantId": rw_grant.grant_id }),
            CallerContext {
                operation_id: "r933-revoked".into(),
                ..caller
            },
            budget(),
        )
        .unwrap();
    let revoked_out = store
        .accept_app_tool_reply(runtime.block_on(revoked_resp.receive()).unwrap())
        .unwrap();
    assert_eq!(revoked_out["listErr"], json!("GRANT_REVOKED"));
    assert_eq!(revoked_out["harnessErr"], json!("GRANT_REVOKED"));

    control.lifecycle().stop_blocking("alice", id).unwrap();
    control.lifecycle().shutdown_blocking().unwrap();
    let _ = fs::set_permissions(&worker_bin, fs::Permissions::from_mode(0o700));
}

#[test]
fn row3118_missing_node_reports_plain_sentence_and_starts_automatically_once_node_appears() {
    crate::test_support::isolated_env_test!();
    std::env::remove_var("CHARIOX_NODE_BIN");
    let scratch = Scratch::new();
    let (worker_bin, real_node_bin) = trusted_node_runtime(&scratch.0);
    let missing_node_bin = scratch.0.join("missing-node");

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
                    decision_id: "row3118_enroll".into(),
                    authority_ref: "kernel_test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();

    let control = AppControlService::new(store.clone());
    control.fixture_node_runtime(worker_bin.clone(), real_node_bin.clone());

    let (_, operation) = first_install::prepare(&control, &runtime, &bytes);
    first_install::approve(&store, &operation);
    control
        .lifecycle()
        .start_first_blocking("alice", "first_request", runtime.handle().clone())
        .unwrap();

    let id = &operation.token.installation_id;
    wait(|| control.active_app_lease("alice", id).is_some());

    // Stop the worker while keeping desired_running = true, then remove usable Node.
    let catalog = store.active_app_event_catalog("alice", id).unwrap();
    control
        .lifecycle()
        .idle_stop_blocking("alice", catalog, || true)
        .unwrap();
    wait(|| control.active_app_lease("alice", id).is_none());
    control.fixture_node_runtime(worker_bin.clone(), missing_node_bin);

    let expected_sentence = "This machine has no Node.js 22 or newer that Chariox can use. Run Chariox Setup's repair on this machine (Setup brings its own) or install Node.js 22 or newer, then try again.";

    // Person-initiated start without usable Node must report the plain missing-Node
    // sentence (never `app_aot_incompatible` or any raw internal code).
    let error = runtime
        .block_on(
            crate::runtime::app_on_demand::app_lease_on_demand_for_person(
                &control, &store, "alice", id,
            ),
        )
        .err()
        .expect("missing Node must refuse App start");
    let crate::error::DaemonError::LocalTransport { message, .. } = error else {
        panic!("expected LocalTransport failure, got {error:?}");
    };
    assert_eq!(message, expected_sentence);
    assert!(
        !message.contains("app_aot_incompatible") && !message.contains("app_"),
        "person-facing failure must not leak raw code: {message}"
    );

    let failed_status = store.app_worker_status("alice", id).unwrap().unwrap();
    assert_eq!(failed_status.phase, WorkerPhase::Failed);
    assert_eq!(
        failed_status.failure.as_deref(),
        Some("app_install_node_runtime_unavailable")
    );

    // Advance the failed record to quarantine (4 failed recovery starts) and verify both:
    // - while Node is still missing, background on-demand returns the plain sentence, and
    // - once a usable Node appears, background on-demand starts the App automatically by itself.
    rusqlite::Connection::open(store.path())
        .unwrap()
        .execute(
            "UPDATE app_worker_lifecycle SET failures = 4 WHERE installation_id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
    let quarantined_status = store.app_worker_status("alice", id).unwrap().unwrap();
    assert!(
        quarantined_status.is_quarantined(),
        "record should be quarantined before checking automatic recovery"
    );

    // Background/agent call while quarantined and Node is still missing keeps returning the plain sentence.
    let bg_error = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control, &store, "alice", id,
        ))
        .err()
        .expect("missing Node must still refuse background on-demand start");
    let crate::error::DaemonError::LocalTransport {
        message: bg_message,
        ..
    } = bg_error
    else {
        panic!("expected LocalTransport failure, got {bg_error:?}");
    };
    assert_eq!(bg_message, expected_sentence);

    // Once a usable Node appears (without restarting the kernel or clearing quarantine manually),
    // even a background on-demand call starts the App automatically by itself.
    control.fixture_node_runtime(worker_bin.clone(), real_node_bin);
    let lease = runtime
        .block_on(crate::runtime::app_on_demand::app_lease_on_demand(
            &control, &store, "alice", id,
        ))
        .expect("App must start by itself once a usable Node is present");
    assert_eq!(
        store.app_worker_status("alice", id).unwrap().unwrap().phase,
        WorkerPhase::Running
    );
    drop(lease);

    control.lifecycle().stop_blocking("alice", id).unwrap();
    control.lifecycle().shutdown_blocking().unwrap();
    let _ = fs::set_permissions(&worker_bin, fs::Permissions::from_mode(0o700));
}
