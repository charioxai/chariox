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
fn row_2350_store_auto_update_preserves_data_and_rolls_back_failed_migration_leaving_old_version_running(
) {
    use base64::Engine as _;
    use chariox_app_package::v2::{ActionDoes, AgentActionGroup};
    use chariox_app_package::{Migration, Migrations};
    use ed25519_dalek::Signer as _;
    use sha2::{Digest as _, Sha256};
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicBool, Ordering};

    crate::test_support::isolated_env_test!();
    let scratch = Scratch::new();
    let (worker_bin, node_bin) = trusted_node_runtime(&scratch.0);

    let signing = SigningKey::from_bytes(&[107u8; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.example.row2350node".into(),
        key_id: "node-k1".into(),
        public_key: signing.verifying_key(),
    };
    let pub_b64 =
        base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());

    let tools = json!({
        "tools": [
            {
                "name": "add",
                "description": "Add a note",
                "inputSchema": {
                    "type": "object",
                    "required": ["title"],
                    "additionalProperties": false,
                    "properties": { "title": { "type": "string" } }
                },
                "outputSchema": {
                    "type": "object",
                    "required": ["items"],
                    "additionalProperties": false,
                    "properties": { "items": { "type": "array", "items": { "type": "string" } } }
                }
            },
            {
                "name": "list",
                "description": "List notes",
                "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                "outputSchema": {
                    "type": "object",
                    "required": ["items"],
                    "additionalProperties": false,
                    "properties": { "items": { "type": "array", "items": { "type": "string" } } }
                }
            }
        ]
    });
    let index_mjs = r#"
import registry from 'chariox:app/registry@1.0.0';
import state from 'chariox:app/state@1.0.0';

export const handlers = {
  register() {
    registry.tool('add');
    registry.tool('list');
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
      return JSON.stringify({ items });
    }
    if (name === 'list') {
      const existing = await state.get('items');
      const items = existing ? JSON.parse(existing.value) : [];
      return JSON.stringify({ items });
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
    let failing_migration_mjs = r#"
export async function migrate(_from, to, { state }) {
  const existing = await state.get('items');
  await state.transact({
    schemaVersion: to,
    checks: [{ key: 'items', version: existing ? existing.version : null }],
    writes: [
      { tag: 'put', val: ['items', JSON.stringify(['corrupted-by-v11'])] },
      { tag: 'put', val: ['partial_write', JSON.stringify(true)] },
    ],
    occurrences: [],
    wakes: [],
  });
  // Brief pause after committing so the test witness can observe the real SQLite write before
  // the migration throws and triggers snapshot rollback.
  await new Promise(resolve => setTimeout(resolve, 250));
  throw { code: 'NOTES_BAD_MIGRATION', message: 'failed after mutating state' };
}
"#;

    let pack_version = |version: &str, with_failing_migration: bool| -> Vec<u8> {
        let migrations = with_failing_migration.then(|| Migrations {
            directory: "migrations".into(),
            target_version: 1,
            steps: vec![Migration {
                from: 0,
                to: 1,
                entry: "migrations/0-to-1.mjs".into(),
            }],
        });
        let manifest = ManifestV2 {
            schema: "chariox.app.v2".into(),
            app_id: "com.example.row2350node.notes".into(),
            version: version.into(),
            display_name: Some("Row 2350 Notes".into()),
            icon: None,
            publisher: Publisher {
                id: publisher.publisher_id.clone(),
                key_id: publisher.key_id.clone(),
                name: "Row 2350 Node Publisher".into(),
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
            agent_actions: vec![AgentActionGroup {
                id: "all".into(),
                name: "Use Notes".into(),
                does: ActionDoes::Change,
                labels: Default::default(),
                per: Vec::new(),
                actions: vec!["add".into(), "list".into()],
            }],
            capabilities: Capabilities::default(),
            migrations,
            idempotent_tools: vec!["list".into()],
        };
        let mut files = BTreeMap::from([
            ("runtime/index.mjs".into(), index_mjs.as_bytes().to_vec()),
            (
                "ui/index.html".into(),
                b"<!doctype html><main>Row 2350 Notes</main>".to_vec(),
            ),
            (
                "schemas/tools.json".into(),
                serde_json::to_vec(&tools).unwrap(),
            ),
        ]);
        if with_failing_migration {
            files.insert(
                "migrations/0-to-1.mjs".into(),
                failing_migration_mjs.as_bytes().to_vec(),
            );
        }
        chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &PackageLimits::default())
            .expect("pack node v2 auto-update fixture")
    };

    let v1_pkg = pack_version("1.0.0", false);
    let v11_bad_pkg = pack_version("1.1.0", true);
    let v12_ok_pkg = pack_version("1.2.0", false);

    let make_catalog = |version: &str, pkg: &[u8]| -> (Vec<u8>, String, Vec<u8>) {
        let now_ms = crate::session::unix_epoch_ms();
        let sha = format!("sha256:{:x}", Sha256::digest(pkg));
        let catalog = serde_json::to_vec(&json!({
            "schema": "chariox.store.catalog.v1",
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Row 2350 Node Publisher",
                "key_id": publisher.key_id
            },
            "apps": [{
                "app_id": "com.example.row2350node.notes",
                "display_name": "Row 2350 Notes",
                "summary": "Notes",
                "description": "Notes",
                "category": "Productivity",
                "version": version,
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Row 2350 Node Publisher",
                    "key_id": publisher.key_id
                },
                "min_kernel_protocol": 1,
                "required_features": ["node_v8"],
                "runtime_engine": "node",
                "package_url": format!("/v1/packages/com.example.row2350node.notes/{version}/notes.chariox-app"),
                "package_sha256": sha,
                "package_bytes": pkg.len() as u64
            }]
        }))
        .unwrap();
        let sig =
            base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());
        (catalog, sig, pkg.to_vec())
    };

    let served = Arc::new(Mutex::new(make_catalog("1.0.0", &v1_pkg)));
    let served_srv = Arc::clone(&served);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let line = req.lines().next().unwrap_or("");
            let (catalog, sig, pkg) = served_srv.lock().unwrap().clone();
            if line.starts_with("GET /v1/catalog.json") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    catalog.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&catalog);
            } else if line.starts_with("GET /v1/catalog.sig") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    sig.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(sig.as_bytes());
            } else if line.starts_with("GET /v1/packages/") {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    pkg.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&pkg);
            }
        }
    });

    let mut config = crate::config::DaemonConfig::for_tests()
        .with_session_history_root(scratch.0.join("history"));
    config.user_config.state.path = Some(scratch.0.join("kernel.sqlite").display().to_string());
    config.user_config.history.operational.path =
        Some(scratch.0.join("operational.sqlite").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(scratch.0.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path = Some(
        scratch
            .0
            .join("artifact-index.sqlite")
            .display()
            .to_string(),
    );
    config.user_config.store = crate::config::UserStoreConfig {
        url: Some(format!("http://{addr}")),
        publisher_id: Some(publisher.publisher_id.clone()),
        key_id: Some(publisher.key_id.clone()),
        public_key_base64: Some(pub_b64),
    };

    let rt = runtime();
    let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let cfg_store = app.config_projection_store();
    let sessions = app.session_state_store();
    let agents = app.agents().clone();
    let attachments = app.attachments().clone();
    let providers = app.providers().clone();
    let tracking = app.provider_process_tracking_store();
    let slices = app.slices();
    let projection = app.session_state_projection_store();
    let runs = app.provider_run_projection_store();
    let history = app.operational_history_store();
    let durable = app.durable_state_store();
    let prompts = app.prompt_state_owner();
    let turns = app.active_turn_store();
    let activity = app.prompt_activity_store();
    let claims = app.prompt_workspace_claim_store();
    let outputs = app.structured_output_record_store();
    let terminal = app.terminal_stream_store();
    let workflow = app.workflow_design_event_store();
    let meta = app.metaagent_event_store();
    let workspace = app.workspace_coordinator();
    let state = crate::runtime::state::KernelRuntimeState::new_with_owned_state(
        Arc::new(tokio::sync::Mutex::new(app)),
        cfg_store,
        sessions,
        agents,
        attachments,
        providers,
        tracking,
        slices,
        projection,
        runs,
        history,
        durable,
        prompts,
        turns,
        activity,
        claims,
        outputs,
        terminal,
        workflow,
        meta,
        workspace,
    );
    crate::runtime::store::clear_catalog_cache_for_test();
    let control = state.app_control().clone();
    control.fixture_node_runtime(worker_bin.clone(), node_bin);
    let store = state.durable_state_store().clone();
    let owner = state.kernel_owner_user_id();

    // 1. Install v1.0.0 through the real Store install path.
    let install_req =
        crate::local::LocalDaemonRequest::Store(crate::local::StoreRequest::Install {
            app_id: "com.example.row2350node.notes".into(),
            version: Some("1.0.0".into()),
            request_id: "r2350-node-v1".into(),
            session_id: None,
        });
    let mut install_cmd = crate::runtime::command::KernelCommand::from_local_request(
        "r2350-v1",
        None,
        None,
        &install_req,
    );
    install_cmd.caller.user_id = Some(owner.clone());
    let crate::local::LocalDaemonRequest::Store(ref inner) = install_req else {
        unreachable!();
    };
    rt.block_on(async {
        crate::runtime::store::execute(&config, &state, &install_cmd, inner)
            .await
            .expect("Store v1.0.0 install accepted");
        let limit = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            control.installs().pump(&state).await;
            if let Ok(op) = store.first_app_install_status(&owner, "r2350-node-v1") {
                assert_ne!(
                    op.phase,
                    InstallPhase::Failed,
                    "v1.0.0 install failed: {:?}",
                    op.failure
                );
                if op.phase == InstallPhase::Committed {
                    break;
                }
            }
            assert!(std::time::Instant::now() < limit, "v1.0.0 never committed");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
    let id = store
        .first_app_install_status(&owner, "r2350-node-v1")
        .unwrap()
        .token
        .installation_id;
    wait(|| control.active_app_lease(&owner, &id).is_some());

    // Write real user data in v1.0.0.
    let call_tool = |local: &str, args: serde_json::Value, op_id: &str| -> serde_json::Value {
        wait(|| control.active_app_lease(&owner, &id).is_some());
        let lease = control.active_app_lease(&owner, &id).unwrap();
        let full_name = lease
            .catalog()
            .app_catalog()
            .tools()
            .find(|spec| spec.local_name == local)
            .unwrap()
            .name
            .clone();
        let resp = store
            .enqueue_app_tool(
                lease.reserve_call(Duration::from_secs(10)).unwrap(),
                &full_name,
                args,
                CallerContext {
                    actor: Actor::Agent("agent-1".into()),
                    room_id: Some("room-1".into()),
                    operation_id: op_id.into(),
                    task_id: None,
                    turn_id: None,
                },
                AppOperationBudget::from_supervisor(|| false),
            )
            .unwrap();
        store
            .accept_app_tool_reply(rt.block_on(resp.receive()).unwrap())
            .unwrap()
    };
    assert_eq!(
        call_tool("add", json!({ "title": "keep-me" }), "r2350-add"),
        json!({ "items": ["keep-me"] })
    );
    assert_eq!(
        call_tool("list", json!({}), "r2350-list-before"),
        json!({ "items": ["keep-me"] })
    );

    // 2. Phase A: publish v1.1.0 whose migration mutates data BEFORE failing!
    // Poll SQLite from a witness thread while v1.1.0 runs so we prove `partial_write` actually
    // committed via `state.transact` before the failure rolled it back.
    *served.lock().unwrap() = make_catalog("1.1.0", &v11_bad_pkg);
    crate::runtime::store::clear_catalog_cache_for_test();
    let witness_stop = Arc::new(AtomicBool::new(false));
    let saw_partial_write = Arc::new(AtomicBool::new(false));
    let witness_stop_bg = Arc::clone(&witness_stop);
    let saw_partial_bg = Arc::clone(&saw_partial_write);
    let witness_path = store.path().to_path_buf();
    let witness_thread = std::thread::spawn(move || {
        use rusqlite::OptionalExtension;
        while !witness_stop_bg.load(Ordering::Acquire) {
            if let Ok(conn) = rusqlite::Connection::open(&witness_path) {
                let _ = conn.busy_timeout(Duration::from_millis(50));
                let val: Option<String> = conn
                    .query_row(
                        "SELECT value_json FROM app_state_values WHERE key='partial_write'",
                        [],
                        |row| row.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if val.as_deref() == Some("true") {
                    saw_partial_bg.store(true, Ordering::Release);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    rt.block_on(crate::runtime::store::auto_update_store_apps(
        &config, &state, &owner, true,
    ));
    witness_stop.store(true, Ordering::Release);
    let _ = witness_thread.join();
    assert!(
        saw_partial_write.load(Ordering::Acquire),
        "test witness must observe partial_write committed in SQLite before rollback"
    );

    // Old v1.0.0 stays active, snapshot rolled back partial writes, old worker runs & reads data!
    let inst_after_fail = store.get_app_installation(&owner, &id).unwrap();
    assert_eq!(inst_after_fail.generation, 1);
    assert_eq!(inst_after_fail.pending_generation, None);
    assert!(!inst_after_fail.admission_paused);
    assert_eq!(
        inst_after_fail.active.as_ref().unwrap().release.version,
        "1.0.0"
    );
    assert_eq!(
        inst_after_fail
            .active
            .as_ref()
            .unwrap()
            .release
            .schema_version,
        0
    );

    let progress_after_fail = control.store_installs().read(&store, &owner);
    let failed_entry = progress_after_fail
        .iter()
        .rev()
        .find(|entry| entry.app_id == "com.example.row2350node.notes")
        .expect("failed auto-update must remain readable in StoreInstalls");
    assert_eq!(failed_entry.step, crate::local::StoreInstallStep::Failed);
    assert_eq!(
        failed_entry.failure.as_deref(),
        Some("app_lifecycle_registration")
    );
    assert_eq!(
        call_tool("list", json!({}), "r2350-list-after-fail"),
        json!({ "items": ["keep-me"] }),
        "old v1.0.0 must stay running and read its exact pre-update data after failed migration rollback"
    );
    assert_eq!(
        local_update::state_value(&store, "partial_write"),
        None,
        "partial write from failed migration must be rolled back"
    );

    // 3. Phase B: publish good v1.2.0 -> auto-update commits silently and preserves exact data!
    *served.lock().unwrap() = make_catalog("1.2.0", &v12_ok_pkg);
    crate::runtime::store::clear_catalog_cache_for_test();
    rt.block_on(crate::runtime::store::auto_update_store_apps(
        &config, &state, &owner, true,
    ));
    let inst_after_ok = store.get_app_installation(&owner, &id).unwrap();
    assert!(
        inst_after_ok.generation > inst_after_fail.generation,
        "committed update must advance generation beyond failed attempt"
    );
    assert_eq!(
        inst_after_ok.active.as_ref().unwrap().release.version,
        "1.2.0"
    );
    assert_eq!(
        call_tool("list", json!({}), "r2350-list-after-ok"),
        json!({ "items": ["keep-me"] }),
        "data must be identical before and after automatic Store update"
    );
    let progress_after_ok = control.store_installs().read(&store, &owner);
    assert!(
        !progress_after_ok
            .iter()
            .any(|entry| entry.app_id == "com.example.row2350node.notes"
                && entry.step == crate::local::StoreInstallStep::Failed),
        "old failed auto-update must clear once the newer release commits"
    );
    assert!(
        store.app_agent_permissions(&owner, &id).unwrap().is_empty(),
        "real automatic Store update must never auto-grant agent permissions"
    );

    control.lifecycle().stop_blocking(&owner, &id).unwrap();
    control.lifecycle().shutdown_blocking().unwrap();
    stop.store(true, Ordering::Release);
    let _ = server.join();
    let _ = fs::set_permissions(&worker_bin, fs::Permissions::from_mode(0o700));
}
