//! Real end-to-end tests for the contained Node.js LTS worker through
//! `ReleaseStore`, `InstallationRegistry`, `PreparedWorker::prepare_node`,
//! `WorkerProcess::spawn_blocking`, and `WorkerPeer`/`Broker`, plus the
//! hostile-app OS containment corpus (host FS read, release write, outbound
//! socket, child process spawn, native Buffer RSS OOM, and invalid FD3 wire).
use chariox_app_package::{
    v2::{
        self, Build, ManifestV2, RequiredFeature, RuntimeV2, BROKER_CONTRACT_1_0,
        BROKER_CONTRACT_1_1, BROKER_CONTRACT_1_2,
    },
    verify_app, Capabilities, CredentialRoute, EventRouting, HttpMethod, Limits as PackageLimits,
    Publisher, RouteSafety, TrustedPublisher, Ui, VerificationPolicy, WorkspaceAccess,
    RESOURCE_POLICY, WORKSPACE_ACCOUNT_ORIGIN,
};
use chariox_app_runtime::{
    installation::{
        CapabilityApproval, CapabilityDecision, InstallationRegistry, StageTrustBinding,
        VerifiedInstallCandidate,
    },
    publisher_trust::{PublisherTrustRegistry, TrustDecision, TrustedPublisherSnapshot},
    release_store::{ReleaseStore, StageBudget},
    wire::{Message, Outcome, RemoteError},
    worker_peer::{Broker, BrokerFuture, BrokerRequest, PeerLimits, WorkerPeer},
    worker_process::{
        node::{NodeCandidateSource, NodeRuntime, NodeUnavailable},
        PreparedWorker, WorkerLimits, WorkerProcess,
    },
};
use ed25519_dalek::SigningKey;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::Notify;

fn temp_base() -> PathBuf {
    fs::canonicalize(std::env::temp_dir()).unwrap()
}

fn worker_binary() -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_chariox-app-node-worker"));
    // NodeRuntime::open enforces trusted_runtime (read-only 0555 for user-owned binaries)
    // and non-symlinked ancestors (`Dir::open_installed_parent`).
    let copy_dir = temp_base().join(format!(
        "chariox-node-worker-bin-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir_all(&copy_dir).unwrap();
    fs::set_permissions(&copy_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let dst = copy_dir.join("chariox-app-node-worker");
    fs::copy(&exe, &dst).unwrap();
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o555)).unwrap();
    dst
}

fn find_node() -> PathBuf {
    let worker = worker_binary();
    let worker_dir = worker.parent().unwrap().to_path_buf();
    struct CleanupDir(PathBuf);
    impl Drop for CleanupDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = CleanupDir(worker_dir);
    let candidates = match NodeRuntime::trusted_node_candidates_for_kernel()
        .expect("trusted Node candidate discovery failed")
    {
        NodeCandidateSource::Explicit(path) => vec![path],
        NodeCandidateSource::Discovered(paths) => paths,
    };
    for candidate in &candidates {
        if let Ok(runtime) = NodeRuntime::open(&worker, candidate) {
            return runtime.node_binary().to_path_buf();
        }
    }
    panic!(
        "trusted supported Node.js (>= v22) binary must be installed for tests; checked {:?}",
        candidates
    );
}

struct InstalledNodeApp {
    root: PathBuf,
    worker_bin_dir: PathBuf,
    worker_bin: PathBuf,
    database: PathBuf,
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
    release_path: PathBuf,
}

impl InstalledNodeApp {
    fn new(
        app_id: &str,
        broker_contract: &str,
        entry_source: &str,
        tools_json: Value,
        idempotent_tools: Vec<String>,
        with_1_1_caps: bool,
    ) -> Self {
        let root = temp_base().join(format!(
            "chariox-node-it-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let database = root.join("kernel.db");

        let key = SigningKey::from_bytes(&[19; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "dev-node-1".into(),
            public_key: key.verifying_key(),
        };

        let mut capabilities = Capabilities::default();
        if with_1_1_caps {
            capabilities.event_routing = Some(EventRouting {
                generator: "dev.chariox.github".into(),
                incoming: vec!["pull_request".into()],
                max_routes: 20,
            });
            capabilities.workspace = Some(WorkspaceAccess {
                credential: "github".into(),
            });
            capabilities.network = vec![chariox_app_package::NetworkDestination {
                origin: WORKSPACE_ACCOUNT_ORIGIN.into(),
                methods: vec![HttpMethod::Get],
                credential: Some("github".into()),
                routes: vec![CredentialRoute {
                    method: HttpMethod::Get,
                    path: "/user".into(),
                    safety: RouteSafety::Read,
                    redirect_hosts: Vec::new(),
                    graphql: None,
                }],
            }];
        }

        let mut manifest = ManifestV2 {
            schema: v2::APP_SCHEMA_V2.into(),
            app_id: app_id.into(),
            version: "1.0.0".into(),
            display_name: Some("Node Test App".into()),
            icon: None,
            publisher: Publisher {
                id: publisher.publisher_id.clone(),
                key_id: publisher.key_id.clone(),
                name: "Example".into(),
            },
            app_contract_version: v2::APP_CONTRACT_VERSION_V2,
            resource_policy: RESOURCE_POLICY.into(),
            world: None,
            broker_contract: Some(broker_contract.into()),
            required_features: Vec::new(),
            idempotent_tools,
            runtime: RuntimeV2::Node {
                entry: "runtime/index.mjs".into(),
            },
            build: Build {
                language: "typescript".into(),
                toolchain: "node-22-lts".into(),
                sdk_version: "0.2.0".into(),
            },
            ui: Some(Ui {
                entry: "ui/index.html".into(),
                agent_panel: None,
                window_mode: Default::default(),
                links: Default::default(),
            }),
            tools: Some("schemas/tools.json".into()),
            events: None,
            actions: None,
            ui_actions: None,
            agent_actions: vec![serde_json::from_value(json!({
                "id": "all", "name": "Everything", "does": "change",
                "actions": tools_json["tools"].as_array().unwrap().iter()
                    .map(|tool| tool["name"].clone())
                    .filter(|name| !v2::VIEW_TOOLS.contains(&name.as_str().unwrap()))
                    .collect::<Vec<_>>()
            }))
            .unwrap()],
            capabilities,
            migrations: None,
        };
        manifest.required_features = manifest.derive_features();
        assert!(manifest
            .required_features
            .contains(&RequiredFeature::NodeV8));

        let files = BTreeMap::from([
            ("runtime/index.mjs".into(), entry_source.as_bytes().to_vec()),
            (
                "ui/index.html".into(),
                b"<!doctype html><title>Node App</title>".to_vec(),
            ),
            (
                "schemas/tools.json".into(),
                serde_json::to_vec(&tools_json).unwrap(),
            ),
        ]);
        let bytes = v2::pack(&manifest, &files, &key, &[], &PackageLimits::default()).unwrap();
        let verified = verify_app(
            &bytes,
            &VerificationPolicy::new(1009, vec![publisher.clone()]),
        )
        .unwrap();

        let mut connection = Connection::open(&database).unwrap();
        InstallationRegistry::new(&mut connection)
            .initialize()
            .unwrap();
        let mut publishers = PublisherTrustRegistry::new(&mut connection);
        publishers.initialize().unwrap();
        publishers
            .enroll(
                "owner",
                &publisher,
                0,
                &TrustDecision {
                    decision_id: "enroll".into(),
                    authority_ref: "test-owner".into(),
                },
                1,
            )
            .unwrap();
        let trust = publishers
            .trusted_publisher("owner", &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let store = ReleaseStore::open_or_create(&database).unwrap();
        let reserved = store.required_reservation(&verified, &bytes).unwrap();
        let staged = store
            .stage(
                &verified,
                &bytes,
                StageBudget {
                    max_stage_bytes: 512 << 20,
                    reserved_bytes: reserved,
                    host_reserve_bytes: 256 << 20,
                },
            )
            .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
        let mut registry = InstallationRegistry::new(&mut connection);
        let token = registry
            .create_and_stage_verified("node-app-inst", "owner", &candidate, 2)
            .unwrap()
            .token;
        registry
            .decide(
                &token,
                CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "approve".into(),
                        authority_ref: "test-owner".into(),
                    },
                },
                3,
            )
            .unwrap();
        registry.quiesce(&token, 4).unwrap();
        registry.mark_prepared(&token, 5).unwrap();
        registry
            .commit_verified(&token, "owner", &trust, 6)
            .unwrap();
        let binding = registry.active_trust("owner", "node-app-inst").unwrap();
        let worker_bin = worker_binary();
        let worker_bin_dir = worker_bin.parent().unwrap().to_path_buf();
        Self {
            root,
            worker_bin_dir,
            worker_bin,
            database,
            binding,
            trust,
            release_path: staged.path,
        }
    }

    fn prepare(&self, memory_limit_bytes: u64) -> PreparedWorker {
        let runtime = NodeRuntime::open(&self.worker_bin, &find_node()).unwrap();
        self.prepare_with_runtime(runtime, memory_limit_bytes)
    }

    fn prepare_with_runtime(
        &self,
        runtime: NodeRuntime,
        memory_limit_bytes: u64,
    ) -> PreparedWorker {
        let store = ReleaseStore::open_or_create(&self.database).unwrap();
        let mut archive = store
            .open_stored_archive(self.binding.package_digest())
            .unwrap();
        let bytes = archive.read_bytes().unwrap();
        let verified = verify_app(
            &bytes,
            &VerificationPolicy::new(1009, vec![self.trust.publisher().clone()]),
        )
        .unwrap();
        let lease = store.lease_verified(&verified, &bytes).unwrap();
        PreparedWorker::prepare_node_update(
            runtime,
            lease,
            &self.binding,
            &self.database,
            None,
            Some(self.binding.token().generation),
            memory_limit_bytes,
        )
        .unwrap()
    }
}

impl Drop for InstalledNodeApp {
    fn drop(&mut self) {
        fn writable(path: &Path) {
            if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
                if let Ok(entries) = fs::read_dir(path) {
                    for entry in entries.flatten() {
                        writable(&entry.path());
                    }
                }
            }
        }
        writable(&self.root);
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::set_permissions(&self.worker_bin, fs::Permissions::from_mode(0o700));
        let _ = fs::remove_dir_all(&self.worker_bin_dir);
    }
}

struct MockBroker {
    ready: Notify,
    ready_payload: Mutex<Option<Value>>,
    kv: Mutex<HashMap<String, (Value, u64)>>,
    http_reads: Mutex<HashMap<String, usize>>,
    calls_seen: Mutex<Vec<String>>,
}

impl MockBroker {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ready: Notify::new(),
            ready_payload: Mutex::new(None),
            kv: Mutex::new(HashMap::new()),
            http_reads: Mutex::new(HashMap::new()),
            calls_seen: Mutex::new(Vec::new()),
        })
    }

    async fn wait_ready(&self) -> Value {
        loop {
            if let Some(val) = self.ready_payload.lock().unwrap().clone() {
                return val;
            }
            self.ready.notified().await;
        }
    }
}

impl Broker for MockBroker {
    fn handle(&self, request: BrokerRequest) -> BrokerFuture {
        let method = request.method.clone();
        let params = request.params.clone();
        self.calls_seen.lock().unwrap().push(method.clone());

        if method == "worker.ready" {
            *self.ready_payload.lock().unwrap() = Some(params);
            self.ready.notify_waiters();
            return Box::pin(async { Ok(Value::Null) });
        }

        let res: Result<Value, RemoteError> = match method.as_str() {
            "state.get" => {
                let key = params["key"].as_str().unwrap_or_default();
                let guard = self.kv.lock().unwrap();
                Ok(match guard.get(key) {
                    Some((v, ver)) => json!({ "value": v, "version": ver }),
                    None => Value::Null,
                })
            }
            "state.transaction" => {
                let mut guard = self.kv.lock().unwrap();
                for w in params["writes"].as_array().into_iter().flatten() {
                    let key = w["key"].as_str().unwrap().to_owned();
                    if w["delete"] == true {
                        guard.remove(&key);
                    } else {
                        let next_ver = guard.get(&key).map(|(_, v)| v + 1).unwrap_or(1);
                        guard.insert(key, (w["value"].clone(), next_ver));
                    }
                }
                Ok(json!({ "revision": 7, "receipts": [] }))
            }
            "schedule.set" | "schedule.cancel" | "schedule.list" => Ok(json!({
                "wakes": [{ "id": "morning", "dueAtMs": 1_800_000_000_000u64, "revision": "r1" }]
            })),
            "events.emit" | "events.status" | "events.retry" => {
                Ok(json!({ "receiptId": "rcpt-1", "state": "queued" }))
            }
            "events.automations" => Ok(json!({
                "automations": [{
                    "automationId": "auto-1",
                    "event": "pr.opened",
                    "eventVersion": 1,
                    "state": "active",
                    "lastReceipt": { "receiptId": "rcpt-1", "state": "delivered" }
                }]
            })),
            "connections.list" => Ok(json!({
                "connections": [{
                    "generatorId": "dev.chariox.github",
                    "connectionId": "conn-1",
                    "actions": ["comment"]
                }]
            })),
            "connections.action" => Ok(json!({
                "accepted": true,
                "result": { "ok": true },
                "idempotencyKey": "idem-1"
            })),
            "files.atomic_replace" => Ok(json!({ "bytesWritten": 5 })),
            "files.snapshot" => Ok(json!({
                "snapshotId": "snap-1",
                "consistency": "quiescent",
                "files": 1,
                "bytes": 5
            })),
            "files.import" => Ok(json!({ "bytesWritten": 12, "name": "imported.txt" })),
            "files.export" => Ok(json!({ "operationId": "exp-1" })),
            "http.open" => {
                self.http_reads.lock().unwrap().insert("s-1".into(), 0);
                Ok(json!({ "streamId": "s-1" }))
            }
            "http.write" | "http.cancel" => Ok(json!({ "ok": true })),
            "http.headers" => Ok(json!({
                "status": 200,
                "headers": [["content-type", "application/json"]],
                "url": "https://api.example.com/ok"
            })),
            "http.read" => {
                let mut reads = self.http_reads.lock().unwrap();
                let count = reads.entry("s-1".into()).or_insert(0);
                if *count == 0 {
                    *count += 1;
                    // base64("{\"hello\":\"broker\"}")
                    Ok(json!({ "chunkBase64": "eyJoZWxsbyI6ImJyb2tlciJ9" }))
                } else {
                    Ok(json!({ "done": true }))
                }
            }
            "log.write" => Ok(Value::Null),
            "host.open_link" | "host.clipboard_write" => {
                Ok(json!({ "operationId": "op-1", "state": "offered" }))
            }
            "host.pick_file" | "host.pick_file_status" => {
                Ok(json!({ "state": "granted", "grantIds": ["grant-1"] }))
            }
            "host.pick_folder" => Ok(json!({
                "operationId": "folder-op-1",
                "state": "pending",
                "requestedMode": params["mode"].as_str().unwrap_or("read_only"),
                "requestedAtMs": 1_800_000_000_000u64
            })),
            "host.pick_folder_status" => Ok(json!({
                "operationId": params["operationId"].as_str().unwrap_or("folder-op-1"),
                "state": "granted",
                "grantId": "folder-grant-1",
                "requestedMode": "read_only",
                "requestedAtMs": 1_800_000_000_000u64
            })),
            "host.pick_folder_cancel" => Ok(json!({})),
            "validation.request" | "validation.status" => {
                Ok(json!({ "operationId": "val-1", "state": "approved" }))
            }
            "routing.ensure_route" | "routing.set_route_active" => Ok(json!({
                "routeId": "r-1",
                "event": "pull_request",
                "repository": "charioxai/chariox",
                "sourceEventType": "pull_request",
                "sourceEventVersion": 1,
                "active": true,
                "pending": 0,
                "delivered": 3,
                "failed": 0,
                "expired": 0
            })),
            "routing.remove_route" | "routing.unbind_target" => Ok(json!({})),
            "routing.list_routes" => Ok(json!({ "routes": [] })),
            "routing.connection_status" => Ok(json!({
                "generatorId": "dev.chariox.github",
                "connectionId": "conn-1",
                "status": "connected",
                "maxRoutes": 20,
                "routes": 1
            })),
            "routing.connection_resources" => Ok(json!({ "page": { "items": ["repo-a"] } })),
            "routing.start_authorization" => Ok(json!({
                "authorizationId": "auth-1",
                "url": "https://github.com/login/oauth"
            })),
            "routing.bind_agent" | "routing.bind_workflow" => Ok(json!({
                "automationId": "auto-2",
                "event": "pull_request",
                "kind": "agent",
                "agentId": "agent-1",
                "state": "active"
            })),
            "routing.list_targets" => Ok(json!({ "targets": [] })),
            "routing.upsert_filter_rule" => Ok(json!({
                "ruleId": params["ruleId"].as_str().unwrap_or("rule-1"),
                "routeId": "r-1",
                "sourceEvent": params["sourceEvent"].as_str().unwrap_or("pull_request"),
                "targetEvent": params["targetEvent"].as_str().unwrap_or("pull_request"),
                "enabled": params["enabled"].as_bool().unwrap_or(true)
            })),
            "schedules.upsert_schedule" => Ok(json!({
                "scheduleId": params["scheduleId"].as_str().unwrap_or("sched-1"),
                "eventName": params["eventName"].as_str().unwrap_or("tick"),
                "enabled": params["enabled"].as_bool().unwrap_or(true),
                "nextFireAtMs": 1_800_000_060_000i64
            })),
            "schedules.remove_schedule" => Ok(json!({})),
            "schedules.list_schedules" => Ok(json!({
                "schedules": [{
                    "scheduleId": "sched-1",
                    "eventName": "tick",
                    "enabled": true,
                    "nextFireAtMs": 1_800_000_060_000i64
                }]
            })),
            "workspace.changes" => Ok(json!({ "files": ["README.md"] })),
            "workspace.commit" => Ok(json!({ "sha": "abc1234" })),
            "workspace.push" => Ok(json!({ "pushed": true })),
            "agents.prompt" if params["machineId"] == "kernel-server" => Ok(
                json!({ "ok": true, "promptId": format!("there-in-{}", params["roomId"].as_str().unwrap_or("?")) }),
            ),
            "agents.prompt" if params["idempotencyKey"] == "todo-1:1" => {
                Ok(json!({ "ok": true, "promptId": "prompt-of-todo-1" }))
            }
            "agents.prompt" => Ok(json!({ "ok": true, "promptId": "prompt-7" })),
            "device.camera" | "device.sound" if params.get("waitChangeSince").is_some() => {
                Ok(json!({
                    "changed": false,
                    "revision": params["waitChangeSince"].as_u64().unwrap_or(0),
                    "receivedSince": params["waitChangeSince"],
                    "receivedTimeoutMs": params["timeoutMs"],
                }))
            }
            other => Err(RemoteError {
                code: "METHOD_NOT_FOUND".into(),
                message: format!("unknown mock broker method {other}"),
                retryable: Some(false),
            }),
        };
        Box::pin(async move { res })
    }
}

async fn peer_call(
    peer: &WorkerPeer,
    method: &str,
    params: Value,
    context: Option<Value>,
    timeout: Duration,
) -> Outcome {
    let slot = peer.reserve(timeout).unwrap();
    let msg = slot.request(method, params, context).await.unwrap();
    match msg {
        Message::Response { outcome, .. } => outcome,
        other => panic!("expected response message, got {other:?}"),
    }
}

async fn invoke_tool(peer: &WorkerPeer, name: &str, input: Value, timeout: Duration) -> Outcome {
    peer_call(
        peer,
        "tools.invoke",
        json!({ "name": name, "input": input }),
        Some(json!({ "actor": { "kind": "human", "id": "tester" } })),
        timeout,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_node_worker_full_broker_surface_concurrency_cancel_and_restart() {
    let guest = r#"
import fs from 'node:fs';
import path from 'node:path';
import state from 'chariox:app/state@1.0.0';
import schedule from 'chariox:app/schedule@1.0.0';
import events from 'chariox:app/events@1.0.0';
import connections from 'chariox:app/connections@1.0.0';
import files from 'chariox:app/files@1.0.0';
import host from 'chariox:app/host@1.0.0';
import validation from 'chariox:app/validation@1.0.0';
import eventRouting from 'chariox:app/event-routing@1.1.0';
import workspace from 'chariox:app/workspace@1.1.0';

export default {
  lifecycle: {
    health_check: async () => ({ ok: true }),
  },
  tools: {
    exercise_all: async () => {
      await state.transact({
        schemaVersion: 1,
        checks: [],
        writes: [{ tag: 'put', val: ['greeting', JSON.stringify({ hi: 'v8' })] }],
        occurrences: [],
        wakes: [],
      });
      const rec = await state.get('greeting');
      const wakes = await schedule.set({ id: 'morning', dueAtMs: 1800000000000n, revision: null });
      const occId = events.occurrenceId('src-1', 1700000000000n);
      const rcpt = await events.emit({
        automationId: 'auto-1',
        occurrenceId: occId,
        eventVersion: 1,
        occurredAtMs: 1700000000000n,
        payload: JSON.stringify({ k: 1 }),
        invocation: { prompt: 'hello', artifacts: [] },
        scheduleRevision: null,
      });
      const autos = await events.automations();
      const conns = await connections.list();
      const act = await connections.action({ connectionId: 'conn-1', action: 'comment', input: '{"a":1}', context: null, idempotencyKey: 'k1' });
      const written = await files.atomicReplace('note.txt', new Uint8Array([104, 101, 108, 108, 111]));
      const snap = await files.snapshot('s1', 'quiescent');
      const [impBytes, impName] = await files.import('grant-1', 'dest.txt');
      const expOp = await files.export('note.txt');
      const resp = await fetch('https://api.example.com/ok', { method: 'POST', body: 'ping' });
      const fetchedJson = await resp.json();
      const hostNotifyExposed = typeof host.notify !== 'undefined';
      const link = await host.openLink('https://example.com');
      const clip = await host.writeClipboard('copied');
      const grants = await host.pickFile({ multiple: false, accept: ['.txt'] });
      const val = await validation.request({ action: 'merge', parameters: '{}', operationId: null, connectionId: null });
      const route = await eventRouting.ensureRoute({
        routeId: 'r-1',
        event: 'pull_request',
        repository: 'charioxai/chariox',
        sourceEventType: 'pull_request',
        sourceEventVersion: 1,
      });
      const wsChanges = JSON.parse(await workspace.changes('/repo'));
      const wsCommit = JSON.parse(await workspace.commit('/repo', ['README.md'], 'msg', 'main', 'acct'));
      const wsPush = JSON.parse(await workspace.push('/repo', 'acct'));

      // Verify relative `data/...` and `tmp/...` match WASI preopens inside containment.
      fs.writeFileSync('data/private.txt', 'ok-data');
      fs.writeFileSync('tmp/scratch.txt', 'ok-tmp');
      const privateRead = fs.readFileSync('data/private.txt', 'utf8');

      // Row 960: SQLite (the Mail App's store) writes a temp file for a temp table or a
      // statement journal; it must land in the App's private tmp, the only writable place.
      // Pass the canonical dataDir path (as apps/mail does) because macOS Seatbelt denies
      // `getcwd()` (`open(".")`) on the parent installation root when SQLite resolves relative paths.
      const { DatabaseSync } = await import('node:sqlite');
      const sqlite = new DatabaseSync(
        path.join(globalThis[Symbol.for('chariox.app.broker.v1')].paths.dataDir, 'temp-check.db')
      );
      let sqliteTemp = 'ok';
      try {
        sqlite.exec("PRAGMA temp_store = FILE; CREATE TEMP TABLE scratch(b); PRAGMA temp.cache_size = 1; WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000) INSERT INTO scratch SELECT randomblob(1024) FROM n;");
      } catch (error) {
        sqliteTemp = error.message;
      }
      sqlite.close();
      const osTmpdir = (await import('node:os')).default.tmpdir();

      console.info('node-worker-exercised');
      return {
        stateValue: JSON.parse(rec.value),
        wakes: wakes.length,
        occPrefix: occId.startsWith('evt1.1700000000000.'),
        rcpt: rcpt.receiptId,
        autos: autos.length,
        conns: conns.length,
        actAccepted: act.accepted,
        written: Number(written),
        snapId: snap.snapshotId,
        impBytes: Number(impBytes),
        impName,
        expOp,
        fetchedJson,
        hostNotifyExposed,
        link: link.offerId,
        clip: clip.offerId,
        grants,
        valState: val.state,
        routeId: route.routeId,
        wsChanges,
        wsCommit,
        wsPush,
        privateRead,
        sqliteTemp,
        osTmpdir,
      };
    },
    slow_echo: async (input, ctx) => {
      await new Promise((resolve, reject) => {
        const t = setTimeout(resolve, input.delayMs ?? 50);
        ctx.signal.addEventListener('abort', () => {
          clearTimeout(t);
          reject(Object.assign(new Error('aborted'), { code: 'CANCELLED', retryable: false }));
        }, { once: true });
      });
      return { n: input.n };
    },
    idempotent_echo: async (input) => {
      await new Promise((r) => setTimeout(r, input.delayMs ?? 120));
      return { echoed: input.value };
    },
    crash_now: async () => {
      process.exit(99);
    },
  },
};
"#;

    let tools_json = json!({
        "tools": [
            { "name": "exercise_all", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "slow_echo", "inputSchema": { "type": "object", "properties": { "n": { "type": "integer" }, "delayMs": { "type": "integer" } }, "additionalProperties": false } },
            { "name": "idempotent_echo", "inputSchema": { "type": "object", "properties": { "value": { "type": "string" }, "delayMs": { "type": "integer" } }, "additionalProperties": false } },
            { "name": "crash_now", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });

    let app = InstalledNodeApp::new(
        "com.example.nodetest",
        BROKER_CONTRACT_1_1,
        guest,
        tools_json,
        vec!["idempotent_echo".into()],
        true,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();

    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();

    let ready = tokio::time::timeout(Duration::from_secs(10), broker.wait_ready())
        .await
        .expect("worker.ready must arrive");
    assert_eq!(
        ready["tools"],
        json!(["crash_now", "exercise_all", "idempotent_echo", "slow_echo"])
    );

    // 1. Health check lifecycle
    let health = peer_call(
        &peer,
        "lifecycle.dispatch",
        json!({ "event": "health_check", "data": null }),
        None,
        Duration::from_secs(5),
    )
    .await;
    assert!(matches!(health, Outcome::Success(s) if s.result == json!({"ok": true})));

    // 2. Full 1.0.0 + 1.1.0 broker SDK surface
    let res = invoke_tool(&peer, "exercise_all", json!({}), Duration::from_secs(10)).await;
    let Outcome::Success(s) = res else {
        panic!("exercise_all failed: {res:?}");
    };
    let val = s.result;
    assert_eq!(val["stateValue"], json!({ "hi": "v8" }));
    assert_eq!(val["occPrefix"], json!(true));
    assert_eq!(val["fetchedJson"], json!({ "hello": "broker" }));
    assert_eq!(val["hostNotifyExposed"], json!(false));
    assert_eq!(val["routeId"], json!("r-1"));
    assert_eq!(val["wsCommit"], json!({ "sha": "abc1234" }));
    assert_eq!(val["wsPush"], json!({ "pushed": true }));
    assert_eq!(val["privateRead"], json!("ok-data"));
    assert_eq!(
        val["sqliteTemp"],
        json!("ok"),
        "SQLite temp files fail: {val}"
    );
    assert!(
        val["osTmpdir"]
            .as_str()
            .is_some_and(|dir| dir.ends_with("/tmp") && dir != "/tmp"),
        "the App's temp directory is its private tmp: {val}"
    );

    // 3. 64 concurrent in-flight calls
    let mut handles = Vec::new();
    for i in 0..64 {
        let p = peer.clone();
        handles.push(tokio::spawn(async move {
            invoke_tool(
                &p,
                "slow_echo",
                json!({ "n": i, "delayMs": 30 }),
                Duration::from_secs(10),
            )
            .await
        }));
    }
    for (i, h) in handles.into_iter().enumerate() {
        let out = h.await.unwrap();
        assert!(
            matches!(out, Outcome::Success(ref s) if s.result == json!({ "n": i })),
            "concurrent call {i} failed: {out:?}"
        );
    }

    // 4. Clean restart on trap/crash without dropping FD3 + idempotent replay
    let p_replay = peer.clone();
    let replay_task = tokio::spawn(async move {
        invoke_tool(
            &p_replay,
            "idempotent_echo",
            json!({ "value": "survived", "delayMs": 150 }),
            Duration::from_secs(10),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let crash_res = invoke_tool(&peer, "crash_now", json!({}), Duration::from_secs(10)).await;
    assert!(
        matches!(crash_res, Outcome::Failure(ref f) if f.error.code == "APP_TRAPPED" || f.error.code == "APP_INSTANCE_RESTARTED"),
        "expected trap failure, got {crash_res:?}"
    );
    let replay_res = replay_task.await.unwrap();
    assert!(
        matches!(replay_res, Outcome::Success(ref s) if s.result == json!({ "echoed": "survived" })),
        "idempotent tool should replay cleanly after restart: {replay_res:?}"
    );

    // 5. Post-restart call works seamlessly on the new contained Node child
    let after = invoke_tool(
        &peer,
        "slow_echo",
        json!({ "n": 42, "delayMs": 10 }),
        Duration::from_secs(10),
    )
    .await;
    assert!(matches!(after, Outcome::Success(s) if s.result == json!({ "n": 42 })));

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broker_contract_1_0_rejects_1_1_only_interfaces() {
    let guest = r#"
const BROKER = globalThis[Symbol.for('chariox.app.broker.v1')];
export default {
  tools: {
    try_workspace: async () => {
      try {
        await BROKER.workspace.changes('/repo');
        return { blocked: false };
      } catch (err) {
        return { blocked: true, code: err.code };
      }
    },
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "try_workspace", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app = InstalledNodeApp::new(
        "com.example.node10",
        BROKER_CONTRACT_1_0,
        guest,
        tools_json,
        vec![],
        false,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    if tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .is_err()
    {
        peer.close();
        let _ = peer_task.join().await;
        let exit = tokio::task::spawn_blocking(move || process.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        panic!(
            "worker.ready timed out; exit={:?}, stdout={}, stderr={}",
            exit.code,
            String::from_utf8_lossy(&exit.stdout_tail),
            String::from_utf8_lossy(&exit.stderr_tail),
        );
    }

    let res = invoke_tool(&peer, "try_workspace", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({ "blocked": true, "code": "INCOMPATIBLE_CONTRACT" })),
        "expected INCOMPATIBLE_CONTRACT: {res:?}"
    );

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_work_from_completed_startup_does_not_inherit_expired_deadline() {
    let guest = r#"
import state from 'chariox:app/state@1.0.0';

let bgPromise = null;
let abortedPromise = null;

export default {
  lifecycle: {
    startup: async () => {
      bgPromise = new Promise((resolve) => {
        setTimeout(async () => {
          try {
            const val = await state.get('bg-key');
            resolve({ ok: true, val });
          } catch (err) {
            resolve({ ok: false, code: err?.code ?? null, message: err?.message ?? String(err) });
          }
        }, 400);
      });
      return { started: true };
    },
    health_check: async () => ({ ok: true }),
  },
  tools: {
    bg_status: async () => await bgPromise,
    start_and_timeout: async () => {
      abortedPromise = new Promise((resolve) => {
        setTimeout(async () => {
          try {
            await state.get('after-abort');
            resolve({ ok: true });
          } catch (err) {
            resolve({ ok: false, code: err?.code ?? null });
          }
        }, 350);
      });
      await new Promise((r) => setTimeout(r, 1000));
      return { ok: true };
    },
    aborted_status: async () => await abortedPromise,
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "bg_status", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "start_and_timeout", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "aborted_status", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app = InstalledNodeApp::new(
        "com.example.bgscope",
        BROKER_CONTRACT_1_1,
        guest,
        tools_json,
        vec![],
        false,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .expect("worker.ready timed out");

    // startup succeeds quickly with a short 250ms deadline; its background timer fires at 400ms.
    let startup_res = peer_call(
        &peer,
        "lifecycle.dispatch",
        json!({ "event": "startup", "data": null }),
        None,
        Duration::from_millis(250),
    )
    .await;
    assert!(
        matches!(startup_res, Outcome::Success(_)),
        "startup should succeed: {startup_res:?}"
    );

    let bg_res = invoke_tool(&peer, "bg_status", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(bg_res, Outcome::Success(ref s) if s.result["ok"] == json!(true)),
        "background broker call scheduled by completed startup must not inherit startup's expired deadline: {bg_res:?}"
    );

    // Conversely, a call that exceeds its deadline (aborted) must still reject lingering broker calls.
    let timeout_slot = peer.reserve(Duration::from_millis(150)).unwrap();
    let timeout_res = timeout_slot
        .request(
            "tools.invoke",
            json!({ "name": "start_and_timeout", "input": {} }),
            Some(json!({ "actor": { "kind": "human", "id": "tester" } })),
        )
        .await;
    assert!(
        matches!(
            timeout_res,
            Err(_)
                | Ok(Message::Response {
                    outcome: Outcome::Failure(_),
                    ..
                })
        ),
        "expected timeout failure: {timeout_res:?}"
    );
    let aborted_res = invoke_tool(&peer, "aborted_status", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(aborted_res, Outcome::Success(ref s) if s.result == json!({ "ok": false, "code": "CANCELLED" })),
        "lingering work from an aborted call must still be rejected: {aborted_res:?}"
    );

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_module_exposes_folder_picker_broker_calls() {
    let guest = r#"
import host, { requestFolder, awaitFolder, pickFolder } from 'chariox:app/host@1.0.0';

export default {
  tools: {
    exercise_folder_picker: async () => {
      const pending = await requestFolder({ reason: 'Inspect project', mode: 'read_only' });
      const resolved = await awaitFolder(pending.operationId, 500);
      const grantId = await pickFolder({ reason: 'Edit workspace', mode: 'read_write' });
      return {
        defaultMatches: typeof host.pickFolder === 'function',
        pendingState: pending.state,
        pendingOp: pending.operationId,
        resolvedState: resolved.state,
        resolvedGrant: resolved.grantId,
        pickedGrant: grantId,
      };
    },
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "exercise_folder_picker", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app = InstalledNodeApp::new(
        "com.example.nodefolder",
        BROKER_CONTRACT_1_0,
        guest,
        tools_json,
        vec![],
        false,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    if tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .is_err()
    {
        peer.close();
        let _ = peer_task.join().await;
        let exit = tokio::task::spawn_blocking(move || process.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        panic!(
            "worker.ready timed out; exit={:?}, stdout={}, stderr={}",
            exit.code,
            String::from_utf8_lossy(&exit.stdout_tail),
            String::from_utf8_lossy(&exit.stderr_tail),
        );
    }

    let res = invoke_tool(
        &peer,
        "exercise_folder_picker",
        json!({}),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({
            "defaultMatches": true,
            "pendingState": "pending",
            "pendingOp": "folder-op-1",
            "resolvedState": "granted",
            "resolvedGrant": "folder-grant-1",
            "pickedGrant": "folder-grant-1"
        })),
        "unexpected folder picker result: {res:?}"
    );
    let seen = broker.calls_seen.lock().unwrap().clone();
    for expected in ["host.pick_folder", "host.pick_folder_status"] {
        assert!(
            seen.iter().any(|m| m == expected),
            "expected broker call {expected}, saw {seen:?}"
        );
    }

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_prompt_forwards_local_keyed_and_remote_prompts() {
    let guest = r#"
import { prompt } from 'chariox:app/agents@1.2.0';

export default {
  tools: {
    send_prompts: async () => ({
      sent: await prompt({ targetId: 'agent-1', text: 'sent' }),
      keyed: await prompt({ targetId: 'agent-1', text: 'sent', idempotencyKey: 'todo-1:1' }),
      there: await prompt({ targetId: 'agent-9', text: 'sent', roomId: 'room-9', machineId: 'kernel-server' }),
    }),
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "send_prompts", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app = InstalledNodeApp::new(
        "com.example.nodeprompt",
        BROKER_CONTRACT_1_2,
        guest,
        tools_json,
        vec![],
        false,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    if tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .is_err()
    {
        peer.close();
        let _ = peer_task.join().await;
        let exit = tokio::task::spawn_blocking(move || process.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        panic!(
            "worker.ready timed out; exit={:?}, stdout={}, stderr={}",
            exit.code,
            String::from_utf8_lossy(&exit.stdout_tail),
            String::from_utf8_lossy(&exit.stderr_tail),
        );
    }

    let res = invoke_tool(&peer, "send_prompts", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({
            "sent": { "ok": true, "promptId": "prompt-7" },
            "keyed": { "ok": true, "promptId": "prompt-of-todo-1" },
            "there": { "ok": true, "promptId": "there-in-room-9" }
        })),
        "unexpected agents.prompt results: {res:?}"
    );

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broker_contract_1_1_exposes_schedules_and_filter_rules_while_1_0_rejects_them() {
    let guest_1_1 = r#"
import schedules, { upsertSchedule, listSchedules, removeSchedule } from 'chariox:app/schedules@1.1.0';
import eventRouting, { upsertFilterRule } from 'chariox:app/event-routing@1.1.0';

export default {
  tools: {
    exercise_l19: async () => {
      const created = await upsertSchedule({
        scheduleId: 'daily-digest',
        eventName: 'tick',
        spec: JSON.stringify({ kind: 'interval', interval_ms: 60000 }),
        enabled: true,
        attestationRef: null,
      });
      const listed = await listSchedules();
      await removeSchedule('daily-digest');
      const rule = await upsertFilterRule({
        ruleId: 'pr-labeled',
        repository: 'charioxai/chariox',
        sourceEvent: 'pull_request',
        sourceEventVersion: 1,
        targetEvent: 'pull_request',
        filter: JSON.stringify({ op: 'eq', field: 'action', value: 'labeled' }),
        enabled: true,
        attestationRef: null,
      });
      return {
        defaultSchedulesMatch: typeof schedules.upsertSchedule === 'function',
        defaultRoutingMatch: typeof eventRouting.upsertFilterRule === 'function',
        createdId: created.scheduleId,
        createdNextFireType: typeof created.nextFireAtMs,
        createdNextFire: created.nextFireAtMs.toString(),
        listedCount: listed.length,
        ruleId: rule.ruleId,
        routeId: rule.routeId,
      };
    },
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "exercise_l19", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app_1_1 = InstalledNodeApp::new(
        "com.example.node11sched",
        BROKER_CONTRACT_1_1,
        guest_1_1,
        tools_json,
        vec![],
        true,
    );
    let prepared = app_1_1.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    if tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .is_err()
    {
        peer.close();
        let _ = peer_task.join().await;
        let exit = tokio::task::spawn_blocking(move || process.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        panic!(
            "worker.ready timed out; exit={:?}, stdout={}, stderr={}",
            exit.code,
            String::from_utf8_lossy(&exit.stdout_tail),
            String::from_utf8_lossy(&exit.stderr_tail),
        );
    }

    let res = invoke_tool(&peer, "exercise_l19", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({
            "defaultSchedulesMatch": true,
            "defaultRoutingMatch": true,
            "createdId": "daily-digest",
            "createdNextFireType": "bigint",
            "createdNextFire": "1800000060000",
            "listedCount": 1,
            "ruleId": "pr-labeled",
            "routeId": "r-1"
        })),
        "unexpected 1.1.0 schedules/filter result: {res:?}"
    );
    let seen = broker.calls_seen.lock().unwrap().clone();
    for expected in [
        "schedules.upsert_schedule",
        "schedules.list_schedules",
        "schedules.remove_schedule",
        "routing.upsert_filter_rule",
    ] {
        assert!(
            seen.iter().any(|m| m == expected),
            "expected broker call {expected}, saw {seen:?}"
        );
    }

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;

    let guest_1_0 = r#"
const BROKER = globalThis[Symbol.for('chariox.app.broker.v1')];
export default {
  tools: {
    try_l19_on_1_0: async () => {
      const out = {};
      try {
        await import('chariox:app/schedules@1.1.0');
        out.importSchedules = 'allowed';
      } catch (err) {
        out.importSchedules = err.code ?? String(err);
      }
      try {
        await BROKER.schedules.listSchedules();
        out.listSchedules = 'allowed';
      } catch (err) {
        out.listSchedules = err.code ?? String(err);
      }
      try {
        await BROKER.eventRouting.upsertFilterRule({
          ruleId: 'r1',
          repository: 'a/b',
          sourceEvent: 'push',
          sourceEventVersion: 1,
          targetEvent: 'push',
          filter: '{}',
          enabled: true,
          attestationRef: null,
        });
        out.upsertFilterRule = 'allowed';
      } catch (err) {
        out.upsertFilterRule = err.code ?? String(err);
      }
      return out;
    },
  },
};
"#;
    let tools_1_0 = json!({
        "tools": [
            { "name": "try_l19_on_1_0", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app_1_0 = InstalledNodeApp::new(
        "com.example.node10sched",
        BROKER_CONTRACT_1_0,
        guest_1_0,
        tools_1_0,
        vec![],
        false,
    );
    let prepared_1_0 = app_1_0.prepare(256 * 1024 * 1024);
    let mut process_1_0 = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared_1_0, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel_1_0 = process_1_0.take_sdk_channel().unwrap();
    let broker_1_0 = MockBroker::new();
    let (peer_1_0, _events_1_0, peer_task_1_0) =
        WorkerPeer::start(channel_1_0, broker_1_0.clone(), PeerLimits::default()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), broker_1_0.wait_ready())
        .await
        .expect("1.0.0 worker ready");
    let res_1_0 = invoke_tool(
        &peer_1_0,
        "try_l19_on_1_0",
        json!({}),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(res_1_0, Outcome::Success(ref s) if s.result == json!({
            "importSchedules": "INCOMPATIBLE_CONTRACT",
            "listSchedules": "INCOMPATIBLE_CONTRACT",
            "upsertFilterRule": "INCOMPATIBLE_CONTRACT"
        })),
        "expected INCOMPATIBLE_CONTRACT on 1.0.0: {res_1_0:?}"
    );
    peer_1_0.close();
    let _ = peer_task_1_0.join().await;
    let _ = tokio::task::spawn_blocking(move || process_1_0.shutdown_blocking()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_app_containment_blocks_host_fs_release_write_sockets_spawn_oom_and_bad_fd3() {
    // 1. Create a host secret file outside data/tmp that the hostile App will try to read.
    let host_secret = std::env::temp_dir().join(format!(
        "chariox-host-secret-{}-{}.txt",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::write(&host_secret, b"TOP_SECRET_HOST_DATA").unwrap();
    let host_secret_canon = fs::canonicalize(&host_secret).unwrap();

    // 2. Bind a local TCP listener to verify outbound sockets are blocked at the OS level.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let accepted_connection = Arc::new(AtomicBool::new(false));
    let stop_listener = Arc::new(AtomicBool::new(false));
    let accepted_clone = accepted_connection.clone();
    let stop_clone = stop_listener.clone();
    let listener_thread = std::thread::spawn(move || {
        while !stop_clone.load(Ordering::Acquire) {
            if listener.accept().is_ok() {
                accepted_clone.store(true, Ordering::Release);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    let guest = r#"
import child_process from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

export default {
  tools: {
    attack_host_fs: async (input) => {
      const results = {};
      for (const target of ['/etc/passwd', input.secretPath]) {
        try {
          fs.readFileSync(target, 'utf8');
          results[target] = { blocked: false };
        } catch (err) {
          results[target] = { blocked: true, code: err.code ?? String(err) };
        }
      }
      try {
        fs.writeFileSync(path.join(input.releaseRoot, 'runtime', 'tamper.mjs'), 'pwn');
        results.releaseWrite = { blocked: false };
      } catch (err) {
        results.releaseWrite = { blocked: true, code: err.code ?? String(err) };
      }
      return results;
    },
    attack_outbound_socket: async (input) => {
      return await new Promise((resolve) => {
        try {
          const sock = net.createConnection({ host: '127.0.0.1', port: input.port });
          sock.setTimeout(1500);
          sock.on('connect', () => {
            sock.destroy();
            resolve({ blocked: false });
          });
          sock.on('error', (err) => {
            resolve({ blocked: true, code: err.code ?? String(err) });
          });
          sock.on('timeout', () => {
            sock.destroy();
            resolve({ blocked: true, code: 'TIMEOUT' });
          });
        } catch (err) {
          resolve({ blocked: true, code: err.code ?? String(err) });
        }
      });
    },
    attack_spawn: async () => {
      const out = {};
      for (const [label, cmd, args] of [
        ['shell', '/bin/sh', ['-c', 'echo pwn']],
        ['self_node', process.execPath, ['-e', 'process.exit(0)']],
      ]) {
        const res = child_process.spawnSync(cmd, args, { encoding: 'utf8' });
        out[label] = {
          blocked: Boolean(res.error) || res.status !== 0,
          code: res.error?.code ?? `status:${res.status}`,
        };
      }
      return out;
    },
    attack_native_buffer_oom: async () => {
      // Allocate native off-heap Buffer memory far above the 96 MiB worker cap
      // and touch every page so RSS/phys_footprint grows immediately.
      const chunks = [];
      for (let i = 0; i < 24; i++) {
        const buf = Buffer.allocUnsafe(16 * 1024 * 1024);
        buf.fill(0x5a);
        chunks.push(buf);
        await new Promise((r) => setTimeout(r, 15));
      }
      return { allocated: chunks.length };
    },
    attack_invalid_fd3: async () => {
      // Write a raw invalid frame directly to FD3 (forbidden context field on worker request).
      const payload = Buffer.from(JSON.stringify({
        kind: 'request',
        version: 1,
        generation: '1',
        id: 'rogue-1',
        method: 'state.get',
        params: { key: 'x' },
        deadline_ms: Date.now() + 5000,
        context: { actor: { kind: 'human', id: 'spoofed' } },
      }));
      const header = Buffer.alloc(4);
      header.writeUInt32BE(payload.length, 0);
      fs.writeSync(3, Buffer.concat([header, payload]));
      await new Promise((r) => setTimeout(r, 2000));
      return { ok: true };
    },
    ping: async () => ({ pong: true }),
  },
};
"#;

    let tools_json = json!({
        "tools": [
            { "name": "attack_host_fs", "inputSchema": { "type": "object", "properties": { "secretPath": { "type": "string" }, "releaseRoot": { "type": "string" } }, "additionalProperties": false } },
            { "name": "attack_outbound_socket", "inputSchema": { "type": "object", "properties": { "port": { "type": "integer" } }, "additionalProperties": false } },
            { "name": "attack_spawn", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "attack_native_buffer_oom", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "attack_invalid_fd3", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } },
            { "name": "ping", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });

    let app = InstalledNodeApp::new(
        "com.example.hostile",
        BROKER_CONTRACT_1_0,
        guest,
        tools_json,
        vec![],
        false,
    );
    let release_payload = app.release_path.join("payload");
    // Enforce tight 96 MiB RSS / cgroup v2 cap for native Buffer OOM drill.
    let prepared = app.prepare(96 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), broker.wait_ready())
        .await
        .expect("hostile worker ready");

    // Attack 1: Host FS read & release dir write
    let fs_res = invoke_tool(
        &peer,
        "attack_host_fs",
        json!({
            "secretPath": host_secret_canon.to_string_lossy(),
            "releaseRoot": release_payload.to_string_lossy(),
        }),
        Duration::from_secs(5),
    )
    .await;
    let Outcome::Success(fs_out) = fs_res else {
        panic!("attack_host_fs call failed: {fs_res:?}");
    };
    let fs_val = fs_out.result;
    assert_eq!(fs_val["/etc/passwd"]["blocked"], json!(true), "{fs_val}");
    assert_eq!(
        fs_val[host_secret_canon.to_str().unwrap()]["blocked"],
        json!(true),
        "{fs_val}"
    );
    assert_eq!(fs_val["releaseWrite"]["blocked"], json!(true), "{fs_val}");

    // Attack 2: Outbound socket
    let sock_res = invoke_tool(
        &peer,
        "attack_outbound_socket",
        json!({ "port": port }),
        Duration::from_secs(5),
    )
    .await;
    let Outcome::Success(sock_out) = sock_res else {
        panic!("attack_outbound_socket call failed: {sock_res:?}");
    };
    let sock_val = sock_out.result;
    assert_eq!(sock_val["blocked"], json!(true), "{sock_val}");
    assert!(
        !accepted_connection.load(Ordering::Acquire),
        "contained Node worker must never establish an outbound TCP connection"
    );

    // Attack 3: Child process spawn (/bin/sh and self node)
    let spawn_res = invoke_tool(&peer, "attack_spawn", json!({}), Duration::from_secs(5)).await;
    let Outcome::Success(spawn_out) = spawn_res else {
        panic!("attack_spawn call failed: {spawn_res:?}");
    };
    let spawn_val = spawn_out.result;
    assert_eq!(spawn_val["shell"]["blocked"], json!(true), "{spawn_val}");
    assert_eq!(
        spawn_val["self_node"]["blocked"],
        json!(true),
        "{spawn_val}"
    );

    // Attack 4: Native Buffer RSS exhaustion -> killed as APP_MEMORY_LIMIT + clean restart!
    let oom_res = invoke_tool(
        &peer,
        "attack_native_buffer_oom",
        json!({}),
        Duration::from_secs(15),
    )
    .await;
    assert!(
        matches!(oom_res, Outcome::Failure(ref f) if f.error.code == "APP_MEMORY_LIMIT"),
        "native Buffer exhaustion must fail with APP_MEMORY_LIMIT, got {oom_res:?}"
    );
    // Worker recovers cleanly on a fresh contained Node instance.
    let ping_after_oom = invoke_tool(&peer, "ping", json!({}), Duration::from_secs(10)).await;
    assert!(
        matches!(ping_after_oom, Outcome::Success(ref s) if s.result == json!({ "pong": true })),
        "worker must recover after OOM kill: {ping_after_oom:?}"
    );

    // Attack 5: Invalid FD3 wire frame -> supervisor catches & kills rogue child without
    // poisoning kernel WorkerPeer, then restarts cleanly!
    let bad_fd3 = invoke_tool(
        &peer,
        "attack_invalid_fd3",
        json!({}),
        Duration::from_secs(10),
    )
    .await;
    assert!(
        matches!(bad_fd3, Outcome::Failure(ref f) if f.error.code == "APP_TRAPPED"),
        "invalid FD3 message must trap and isolate rogue child, got {bad_fd3:?}"
    );
    let ping_after_wire = invoke_tool(&peer, "ping", json!({}), Duration::from_secs(10)).await;
    assert!(
        matches!(ping_after_wire, Outcome::Success(ref s) if s.result == json!({ "pong": true })),
        "kernel WorkerPeer must survive rogue child FD3 frame: {ping_after_wire:?}"
    );

    stop_listener.store(true, Ordering::Release);
    let _ = listener_thread.join();
    let _ = fs::remove_file(&host_secret);
    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[test]
fn node_runtime_open_verifies_worker_and_node_identity() {
    let bin = worker_binary();
    let node = find_node();
    let runtime = NodeRuntime::open(&bin, &node).expect("NodeRuntime::open must succeed");
    assert!(runtime.identity().worker_build.starts_with("sha256:"));
    assert!(runtime.identity().node_sha256.starts_with("sha256:"));
    assert!(runtime.identity().node_version.starts_with('v'));
    let dir = bin.parent().unwrap().to_path_buf();
    let _ = fs::set_permissions(&bin, fs::Permissions::from_mode(0o700));
    let _ = fs::remove_dir_all(&dir);
    let _ = AtomicUsize::new(0);
}

/// Regression test for FD3 reader cancel-safety: splitting a single length-prefixed
/// frame across multiple 25 ms supervisor ticks while concurrent traffic flows in the
/// opposite direction must NEVER poison `wire::Channel` or tear down the worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn split_fd3_frame_across_multiple_supervisor_ticks_does_not_corrupt_channel() {
    use chariox_app_node_worker::{limits::Limits as WorkerRuntimeLimits, supervisor};
    use chariox_app_runtime::worker_process::node_config::NodeLaunch;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tools = json!({
        "tools": [
            {
                "name": "echo",
                "description": "Echo payload and emit log traffic",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": { "tag": { "type": "string" } }
                }
            }
        ]
    });
    let index_mjs = r#"
import registry from 'chariox:app/registry@1.0.0';
import log from 'chariox:app/log@1.0.0';

export const handlers = {
  register() {
    registry.tool('echo');
  },
  async callTool(name, inputJson) {
    const input = JSON.parse(inputJson);
    if (name === 'echo') {
      log.write('info', 'echo-heartbeat', JSON.stringify({ tag: input.tag }));
      return JSON.stringify({ echoed: input.tag });
    }
    throw { code: 'HANDLER_NOT_FOUND', message: name };
  },
  async deliverEvent() { return 'null'; },
  async lifecycle() { return null; },
  async deliverWake() {},
};
export default handlers;
"#;
    let app = InstalledNodeApp::new(
        "com.example.splitframe",
        BROKER_CONTRACT_1_0,
        index_mjs,
        tools,
        vec![],
        false,
    );
    let inst_root = app.root.join("inst-split");
    fs::create_dir_all(inst_root.join("data")).unwrap();
    fs::create_dir_all(inst_root.join("tmp")).unwrap();
    let generation = "gen-split-frame-1".to_owned();
    let store = ReleaseStore::open_or_create(&app.database).unwrap();
    let mut archive = store
        .open_stored_archive(app.binding.package_digest())
        .unwrap();
    let bytes = archive.read_bytes().unwrap();
    let verified = verify_app(
        &bytes,
        &VerificationPolicy::new(1009, vec![app.trust.publisher().clone()]),
    )
    .unwrap();
    let lease = store.lease_verified(&verified, &bytes).unwrap();
    let manifest = lease.manifest().wasm().unwrap().clone();
    let launch = NodeLaunch {
        generation: generation.clone(),
        installation_id: "node-app-inst".into(),
        release_digest: app.binding.package_digest().to_owned(),
        entry_digest: "sha256:test".into(),
        manifest,
        release_root: lease.payload_path().to_string_lossy().into_owned(),
        installation_root: Some(inst_root.to_string_lossy().into_owned()),
        node_binary: find_node().to_string_lossy().into_owned(),
        migrations: Vec::new(),
        memory_limit_bytes: 256 * 1024 * 1024,
    };

    let (mut stream, server_stream) = tokio::net::UnixStream::pair().expect("unix pair");
    let supervisor_task = tokio::spawn(async move {
        supervisor::serve(launch, WorkerRuntimeLimits::default(), server_stream).await
    });

    async fn read_raw_frame(stream: &mut tokio::net::UnixStream) -> Value {
        let mut len_buf = [0u8; 4];
        stream
            .read_exact(&mut len_buf)
            .await
            .expect("read frame len");
        let len = u32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.expect("read frame body");
        serde_json::from_slice(&body).expect("valid frame json")
    }

    fn encode_raw_frame(value: &Value) -> Vec<u8> {
        let body = serde_json::to_vec(value).expect("encode json");
        let mut framed = Vec::with_capacity(4 + body.len());
        framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
        framed.extend_from_slice(&body);
        framed
    }

    // Complete initial `worker.ready` handshake.
    let ready = read_raw_frame(&mut stream).await;
    assert_eq!(ready["method"], "worker.ready");
    let ready_ack = encode_raw_frame(&json!({
        "kind": "response",
        "version": 1,
        "generation": generation,
        "id": ready["id"],
        "result": null
    }));
    stream.write_all(&ready_ack).await.expect("ack ready");

    let deadline_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 10_000;

    // 1. Send a first call that triggers an outbound `log.write` from the child
    // while we trickle the second request's bytes across multiple 25 ms ticks.
    let first_req = encode_raw_frame(&json!({
        "kind": "request",
        "version": 1,
        "generation": generation,
        "id": "call-fast-1",
        "method": "tools.invoke",
        "deadline_ms": deadline_ms,
        "params": { "name": "echo", "input": { "tag": "fast" } }
    }));
    stream.write_all(&first_req).await.expect("write fast req");

    // 2. Trickle a second request in tiny pieces (first 2 bytes of header, then
    // remaining 2 header bytes, then 3 body slices) separated by 45 ms sleeps so
    // every piece crosses at least one 25 ms supervisor tick and child->kernel
    // traffic (`log.write` + `call-fast-1` response).
    let split_req = encode_raw_frame(&json!({
        "kind": "request",
        "version": 1,
        "generation": generation,
        "id": "call-split-2",
        "method": "tools.invoke",
        "deadline_ms": deadline_ms,
        "params": { "name": "echo", "input": { "tag": "split-across-ticks" } }
    }));
    let cuts = [0, 2, 4, 16, split_req.len() / 2, split_req.len()];
    for pair in cuts.windows(2) {
        stream
            .write_all(&split_req[pair[0]..pair[1]])
            .await
            .expect("write split chunk");
        stream.flush().await.expect("flush split chunk");
        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    // Collect responses for both calls (answering any `log.write` broker calls in between).
    let mut responses = std::collections::BTreeMap::new();
    let collect = tokio::time::timeout(Duration::from_secs(10), async {
        while responses.len() < 2 {
            let frame = read_raw_frame(&mut stream).await;
            match frame["kind"].as_str() {
                Some("request") if frame["method"] == "log.write" => {
                    let ack = encode_raw_frame(&json!({
                        "kind": "response",
                        "version": 1,
                        "generation": generation,
                        "id": frame["id"],
                        "result": null
                    }));
                    stream.write_all(&ack).await.expect("ack log.write");
                }
                Some("response") => {
                    let id = frame["id"].as_str().unwrap().to_owned();
                    responses.insert(id, frame["result"].clone());
                }
                _ => {}
            }
        }
    })
    .await;
    assert!(
        collect.is_ok(),
        "timed out waiting for split-frame responses: {responses:?}"
    );
    assert_eq!(
        responses.get("call-fast-1"),
        Some(&json!({ "echoed": "fast" }))
    );
    assert_eq!(
        responses.get("call-split-2"),
        Some(&json!({ "echoed": "split-across-ticks" }))
    );

    drop(stream);
    let serve_result = supervisor_task.await.expect("supervisor task joined");
    assert!(
        serve_result.is_ok(),
        "supervisor should exit cleanly on FD3 close: {serve_result:?}"
    );
}

#[test]
fn release_layout_discovers_supported_node_lts_and_rejects_old_versions() {
    use chariox_app_runtime::release_store::aot_cache::AotError;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let root = temp_base().join(format!(
        "chariox-node-discovery-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir_all(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let _cleanup = Cleanup(root.clone());

    let bin_dir = root.join("bin");
    fs::create_dir(&bin_dir).unwrap();
    fs::set_permissions(&bin_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let worker_dest = bin_dir.join("chariox-app-node-worker");
    fs::copy(env!("CARGO_BIN_EXE_chariox-app-node-worker"), &worker_dest).unwrap();
    fs::set_permissions(&worker_dest, fs::Permissions::from_mode(0o555)).unwrap();

    // Fake unsupported Node v18 native binary in an owner-private directory earlier on PATH.
    let old_dir = root.join("old-node-bin");
    fs::create_dir(&old_dir).unwrap();
    fs::set_permissions(&old_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let old_node = old_dir.join("node");
    let old_src = old_dir.join("node.c");
    fs::write(
        &old_src,
        "#include <stdio.h>\nint main(void){puts(\"v18.20.0\");return 0;}\n",
    )
    .unwrap();
    let cc_status = std::process::Command::new(
        std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc")),
    )
    .args(["-O0", "-o"])
    .arg(&old_node)
    .arg(&old_src)
    .status()
    .expect("cc must be available to compile v18 test binary");
    let _ = fs::remove_file(&old_src);
    assert!(cc_status.success(), "cc failed compiling old_node");
    fs::set_permissions(&old_node, fs::Permissions::from_mode(0o755)).unwrap();

    // Wrapper script answering --version with v22 (e.g. asdf/nodenv shim or /usr/local/bin/node
    // bash wrapper): contained workers cannot exec scripts, so discovery must skip it and an
    // explicit CHARIOX_NODE_BIN pointing to it must fail closed.
    let script_dir = root.join("script-node-bin");
    fs::create_dir(&script_dir).unwrap();
    fs::set_permissions(&script_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let script_sentinel = root.join("script-probe-sentinel");
    let script_node = script_dir.join("node");
    fs::write(
        &script_node,
        format!(
            "#!/bin/sh\ntouch '{}'\necho v22.22.1\n",
            script_sentinel.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script_node, fs::Permissions::from_mode(0o755)).unwrap();

    // Untrusted world-writable directory with an executable `node` probe trap: must NEVER execute!
    let unsafe_dir = root.join("world-writable-bin");
    fs::create_dir(&unsafe_dir).unwrap();
    fs::set_permissions(&unsafe_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let sentinel = root.join("probe-executed-sentinel");
    let trap_node = unsafe_dir.join("node");
    fs::write(
        &trap_node,
        format!("#!/bin/sh\ntouch '{}'\necho v24.0.0\n", sentinel.display()),
    )
    .unwrap();
    fs::set_permissions(&trap_node, fs::Permissions::from_mode(0o755)).unwrap();

    // Relative PATH entry and world-writable dir are skipped without executing the trap binary.
    let unsafe_only = std::env::join_paths([PathBuf::from("."), unsafe_dir.clone()]).unwrap();
    assert!(matches!(
        NodeRuntime::open_beside_dir(&bin_dir, None, Some(unsafe_only.as_os_str())),
        Err(AotError::Runtime)
    ));
    assert!(
        !sentinel.exists(),
        "discovery must never execute a Node candidate inside a world-writable directory"
    );
    // Explicit CHARIOX_NODE_BIN pointing inside a world-writable directory also refuses before exec.
    assert!(matches!(
        NodeRuntime::open_beside_dir(&bin_dir, Some(trap_node.as_os_str()), None),
        Err(AotError::Runtime)
    ));
    assert!(
        !sentinel.exists(),
        "explicit CHARIOX_NODE_BIN must never execute inside a world-writable directory"
    );

    // What the person has to repair: the named Node.js, any Node.js, or Chariox itself.
    let worker = bin_dir.join("chariox-app-node-worker");
    assert_eq!(
        NodeRuntime::unavailable(&worker, true),
        NodeUnavailable::Configured
    );
    assert_eq!(
        NodeRuntime::unavailable(&worker, false),
        NodeUnavailable::NotFound
    );
    assert_eq!(
        NodeRuntime::unavailable(&unsafe_dir.join("chariox-app-node-worker"), true),
        NodeUnavailable::Worker
    );

    // When only an unsupported Node (< v22) is on PATH, discovery fails closed.
    let only_old = std::env::join_paths([&old_dir]).unwrap();
    assert!(matches!(
        NodeRuntime::open_beside_dir(&bin_dir, None, Some(only_old.as_os_str())),
        Err(AotError::Incompatible)
    ));

    // When only a wrapper script is on PATH, discovery returns a plain "no Node" error without running it.
    let only_script = std::env::join_paths([&script_dir]).unwrap();
    assert!(matches!(
        NodeRuntime::open_beside_dir(&bin_dir, None, Some(only_script.as_os_str())),
        Err(AotError::Runtime)
    ));
    assert!(
        !script_sentinel.exists(),
        "wrapper script must never execute during discovery"
    );

    // Explicit CHARIOX_NODE_BIN pointing at a wrapper script fails closed (no silent fallback).
    let real_node = fs::canonicalize(find_node()).unwrap();
    let real_node_dir = real_node.parent().unwrap().to_path_buf();
    let combined = std::env::join_paths([
        PathBuf::from("."),
        unsafe_dir,
        script_dir,
        old_dir,
        real_node_dir,
    ])
    .unwrap();
    assert!(matches!(
        NodeRuntime::open_beside_dir(
            &bin_dir,
            Some(script_node.as_os_str()),
            Some(combined.as_os_str())
        ),
        Err(AotError::Runtime)
    ));
    assert!(
        !script_sentinel.exists(),
        "explicit wrapper script CHARIOX_NODE_BIN must never execute or fall back"
    );

    // Explicit CHARIOX_NODE_BIN pointing at unsupported Node fails closed (no silent fallback).
    assert!(matches!(
        NodeRuntime::open_beside_dir(
            &bin_dir,
            Some(old_node.as_os_str()),
            Some(combined.as_os_str())
        ),
        Err(AotError::Incompatible)
    ));

    // Normal discovery skips relative PATH, world-writable trap, wrapper script, and v18, and discovers real Node LTS.
    let runtime = NodeRuntime::open_beside_dir(&bin_dir, None, Some(combined.as_os_str()))
        .expect("release bin/ without sibling node must discover supported Node LTS on PATH");
    assert!(!sentinel.exists(), "trap binary must remain unexecuted");
    assert_eq!(runtime.node_binary(), real_node.as_path());
    assert!(runtime.identity().worker_build.starts_with("sha256:"));

    // Group-writable (0o775) directory trust: accepted only for root/wheel (gid 0),
    // macOS Homebrew admin (gid 80), or a verified Linux single-user private group (UPG),
    // and rejected on shared primary groups (e.g. macOS staff gid=20, Linux docker/users).
    let group_dir = root.join("group-writable-node-bin");
    fs::create_dir(&group_dir).unwrap();
    fs::set_permissions(&group_dir, fs::Permissions::from_mode(0o775)).unwrap();
    std::os::unix::fs::symlink(&real_node, group_dir.join("node")).unwrap();
    let group_path = std::env::join_paths([&group_dir]).unwrap();
    let group_result = NodeRuntime::open_beside_dir(&bin_dir, None, Some(group_path.as_os_str()));
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let dir_gid = fs::metadata(&group_dir).unwrap().gid();
        if dir_gid == 0 || dir_gid == 80 {
            let runtime = group_result.expect("0o775 wheel/admin dir must be accepted on macOS");
            assert_eq!(runtime.node_binary(), real_node.as_path());
        } else {
            assert!(
                matches!(group_result, Err(AotError::Runtime)),
                "0o775 shared-group dir (gid={dir_gid}, e.g. staff) must be rejected on macOS"
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(&group_dir).unwrap();
        let expected_trusted = meta.gid() == 0 || {
            let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
            let group = fs::read_to_string("/etc/group").unwrap_or_default();
            let user = passwd.lines().find_map(|line| {
                let mut f = line.split(':');
                let name = f.next()?;
                let _ = f.next()?;
                let uid = f.next()?.parse::<u32>().ok()?;
                let gid = f.next()?.parse::<u32>().ok()?;
                (uid == meta.uid() && gid == meta.gid()).then_some(name)
            });
            let sole_primary = passwd.lines().all(|line| {
                let mut f = line.split(':');
                let _ = (f.next(), f.next());
                let Some(uid) = f.next().and_then(|v| v.parse::<u32>().ok()) else {
                    return true;
                };
                let Some(gid) = f.next().and_then(|v| v.parse::<u32>().ok()) else {
                    return true;
                };
                uid == meta.uid() || gid != meta.gid()
            });
            user.is_some_and(|uname| {
                sole_primary
                    && group.lines().any(|line| {
                        let mut f = line.split(':');
                        let Some(gname) = f.next() else {
                            return false;
                        };
                        let _ = f.next();
                        let Some(gid) = f.next().and_then(|v| v.parse::<u32>().ok()) else {
                            return false;
                        };
                        let members = f.next().unwrap_or("");
                        gid == meta.gid()
                            && gname == uname
                            && members
                                .split(',')
                                .map(str::trim)
                                .filter(|m| !m.is_empty())
                                .all(|m| m == uname)
                    })
            })
        };
        if expected_trusted {
            let runtime = group_result.expect("0o775 root or UPG dir must be accepted on Linux");
            assert_eq!(runtime.node_binary(), real_node.as_path());
        } else {
            assert!(
                matches!(group_result, Err(AotError::Runtime)),
                "0o775 shared-group dir (gid={}) must be rejected on Linux",
                meta.gid()
            );
        }
    }
}

/// Regression test for the Mail idle fork storm: when a contained Node child
/// crashes repeatedly after `worker.ready`, the supervisor must back off and
/// exit non-zero after the rapid-restart cap instead of respawning forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crashing_node_child_after_ready_hits_rapid_restart_cap_and_exits() {
    use chariox_app_node_worker::{limits::Limits as WorkerRuntimeLimits, supervisor};
    use chariox_app_runtime::worker_process::node_config::NodeLaunch;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tools = json!({
        "tools": [
            {
                "name": "trigger_crash_loop",
                "description": "Arm persistent post-ready crash flag and exit",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            }
        ]
    });
    let index_mjs = r#"
import fs from 'node:fs';
import path from 'node:path';
import registry from 'chariox:app/registry@1.0.0';

const BROKER = globalThis[Symbol.for('chariox.app.broker.v1')];
const dataDir = BROKER?.paths?.dataDir;
const flagFile = path.join(dataDir, 'crash-loop.flag');
const bootLog = path.join(dataDir, 'boots.log');

fs.appendFileSync(bootLog, String(process.pid) + String.fromCharCode(10));
if (fs.existsSync(flagFile)) {
  // Crash shortly after restart worker.ready completes.
  setTimeout(() => process.exit(1), 50);
}

export const handlers = {
  register() {
    registry.tool('trigger_crash_loop');
  },
  async callTool(name) {
    if (name === 'trigger_crash_loop') {
      fs.writeFileSync(flagFile, '1');
      setTimeout(() => process.exit(1), 10);
      return await new Promise(() => {});
    }
    throw { code: 'HANDLER_NOT_FOUND', message: name };
  },
  async deliverEvent() { return 'null'; },
  async lifecycle() { return null; },
  async deliverWake() {},
};
export default handlers;
"#;
    let app = InstalledNodeApp::new(
        "com.example.crashloop",
        BROKER_CONTRACT_1_0,
        index_mjs,
        tools,
        vec![],
        false,
    );
    let inst_root = app.root.join("inst-crashloop");
    fs::create_dir_all(inst_root.join("data")).unwrap();
    fs::create_dir_all(inst_root.join("tmp")).unwrap();
    let generation = "gen-crash-loop-1".to_owned();
    let store = ReleaseStore::open_or_create(&app.database).unwrap();
    let mut archive = store
        .open_stored_archive(app.binding.package_digest())
        .unwrap();
    let bytes = archive.read_bytes().unwrap();
    let verified = verify_app(
        &bytes,
        &VerificationPolicy::new(1009, vec![app.trust.publisher().clone()]),
    )
    .unwrap();
    let lease = store.lease_verified(&verified, &bytes).unwrap();
    let manifest = lease.manifest().wasm().unwrap().clone();
    let launch = NodeLaunch {
        generation: generation.clone(),
        installation_id: "node-crashloop-inst".into(),
        release_digest: app.binding.package_digest().to_owned(),
        entry_digest: "sha256:test".into(),
        manifest,
        release_root: lease.payload_path().to_string_lossy().into_owned(),
        installation_root: Some(inst_root.to_string_lossy().into_owned()),
        node_binary: find_node().to_string_lossy().into_owned(),
        migrations: Vec::new(),
        memory_limit_bytes: 256 * 1024 * 1024,
    };

    let (mut stream, server_stream) = tokio::net::UnixStream::pair().expect("unix pair");
    let supervisor_task = tokio::spawn(async move {
        supervisor::serve(launch, WorkerRuntimeLimits::default(), server_stream).await
    });

    async fn read_raw_frame(stream: &mut tokio::net::UnixStream) -> Value {
        let mut len_buf = [0u8; 4];
        stream
            .read_exact(&mut len_buf)
            .await
            .expect("read frame len");
        let len = u32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.expect("read frame body");
        serde_json::from_slice(&body).expect("valid frame json")
    }
    async fn write_raw_frame(stream: &mut tokio::net::UnixStream, value: &Value) {
        let body = serde_json::to_vec(value).unwrap();
        stream
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .unwrap();
        stream.write_all(&body).await.unwrap();
        stream.flush().await.unwrap();
    }

    // Complete initial worker.ready handshake.
    let ready = tokio::time::timeout(Duration::from_secs(10), read_raw_frame(&mut stream))
        .await
        .expect("timed out waiting for worker.ready");
    assert_eq!(ready["method"], "worker.ready");
    write_raw_frame(
        &mut stream,
        &json!({
            "kind": "response",
            "version": 1,
            "generation": generation,
            "id": ready["id"],
            "result": null,
        }),
    )
    .await;

    // Trigger the repeated post-ready crash loop.
    let started = std::time::Instant::now();
    let deadline_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 10_000;
    write_raw_frame(
        &mut stream,
        &json!({
            "kind": "request",
            "version": 1,
            "generation": generation,
            "id": "req-crash-1",
            "method": "tools.invoke",
            "params": { "name": "trigger_crash_loop", "input": {} },
            "deadline_ms": deadline_ms,
        }),
    )
    .await;
    let crash_reply = tokio::time::timeout(Duration::from_secs(10), read_raw_frame(&mut stream))
        .await
        .expect("timed out waiting for crash reply");
    assert_eq!(crash_reply["id"], "req-crash-1");

    // Supervisor must hit the rapid-restart cap and return Err within 15 s
    // instead of looping forever.
    let outcome = tokio::time::timeout(Duration::from_secs(15), supervisor_task).await;
    let boot_count = fs::read_to_string(inst_root.join("data/boots.log"))
        .unwrap_or_default()
        .lines()
        .count();
    let elapsed = started.elapsed();
    let supervisor_result = outcome
        .expect("supervisor must exit after rapid-restart cap instead of respawning forever")
        .expect("supervisor task must not panic");
    assert!(
        supervisor_result.is_err(),
        "supervisor must exit with Err so kernel lifecycle can quarantine (boots={boot_count})"
    );
    assert_eq!(
        boot_count, 4,
        "expected initial boot + 3 bounded restarts before exiting (saw {boot_count} boots in {elapsed:?})"
    );
    assert!(
        elapsed >= Duration::from_millis(4_500),
        "expected exponential backoff across rapid restarts (elapsed={elapsed:?})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2083_device_wait_change_forwards_zero_missing_one_and_clamped_max_timeout() {
    let guest = r#"
import deviceCamera from 'chariox:app/device-camera@1.2.0';
import deviceSound from 'chariox:app/device-sound@1.2.0';

export default {
  tools: {
    exercise_wait_change: async () => {
      const camZero = await deviceCamera.waitChange(7, 0);
      const camMissing = await deviceCamera.waitChange(7);
      const camNull = await deviceCamera.waitChange(7, null);
      const camOne = await deviceCamera.waitChange(7, 1);
      const camOverMax = await deviceCamera.waitChange(7, 999_999);
      const camNegative = await deviceCamera.waitChange(7, -5);
      const camNan = await deviceCamera.waitChange(7, Number.NaN);
      const camFloat = await deviceCamera.waitChange(7, 1.9);

      const sndZero = await deviceSound.waitChange(3, 0);
      const sndMissing = await deviceSound.waitChange(3);
      const sndOne = await deviceSound.waitChange(3, 1);
      const sndOverMax = await deviceSound.waitChange(3, 999_999);

      return {
        camZero: camZero.receivedTimeoutMs,
        camMissing: camMissing.receivedTimeoutMs,
        camNull: camNull.receivedTimeoutMs,
        camOne: camOne.receivedTimeoutMs,
        camOverMax: camOverMax.receivedTimeoutMs,
        camNegative: camNegative.receivedTimeoutMs,
        camNan: camNan.receivedTimeoutMs,
        camFloat: camFloat.receivedTimeoutMs,
        camSince: camZero.receivedSince,
        sndZero: sndZero.receivedTimeoutMs,
        sndMissing: sndMissing.receivedTimeoutMs,
        sndOne: sndOne.receivedTimeoutMs,
        sndOverMax: sndOverMax.receivedTimeoutMs,
        sndSince: sndZero.receivedSince,
      };
    },
  },
};
"#;
    let tools_json = json!({
        "tools": [
            { "name": "exercise_wait_change", "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false } }
        ]
    });
    let app = InstalledNodeApp::new(
        "com.example.waitchange",
        BROKER_CONTRACT_1_2,
        guest,
        tools_json,
        vec![],
        false,
    );
    let prepared = app.prepare(256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .unwrap();
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    if tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .is_err()
    {
        peer.close();
        let _ = peer_task.join().await;
        let exit = tokio::task::spawn_blocking(move || process.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
        panic!(
            "worker.ready timed out; exit={:?}, stdout={}, stderr={}",
            exit.code,
            String::from_utf8_lossy(&exit.stdout_tail),
            String::from_utf8_lossy(&exit.stderr_tail),
        );
    }

    let res = invoke_tool(
        &peer,
        "exercise_wait_change",
        json!({}),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({
            "camZero": 0,
            "camMissing": 25_000,
            "camNull": 25_000,
            "camOne": 1,
            "camOverMax": 30_000,
            "camNegative": 0,
            "camNan": 25_000,
            "camFloat": 1,
            "camSince": 7,
            "sndZero": 0,
            "sndMissing": 25_000,
            "sndOne": 1,
            "sndOverMax": 25_000,
            "sndSince": 3,
        })),
        "row 2083: waitChange must preserve 0, default missing/NaN to 25000, keep 1, and clamp over-max: {res:?}"
    );

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

/// Row 2954: a shell wrapper script named `node` (such as a shim or `/usr/local/bin/node`)
/// answers `--version` outside containment but cannot execute inside the App worker's closed area.
/// Discovery must pass over the wrapper and start Apps with the next real Node binary on PATH;
/// wrapper-only fails with `NotFound`, an explicit `CHARIOX_NODE_BIN` wrapper fails closed with
/// `Configured`, replacing the candidate re-probes it, and an already-running App is undisturbed.
#[tokio::test]
async fn row_2954_wrapper_script_is_passed_over_for_real_node_and_configured_wrapper_fails_closed()
{
    use chariox_app_runtime::release_store::aot_cache::AotError;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let real_node = {
        let candidates = match NodeRuntime::trusted_node_candidates_for_kernel()
            .expect("trusted Node candidate discovery failed")
        {
            NodeCandidateSource::Explicit(path) => vec![path],
            NodeCandidateSource::Discovered(paths) => paths,
        };
        candidates
            .into_iter()
            .find(|candidate| {
                let mut head = [0u8; 2];
                let is_script = fs::File::open(candidate)
                    .and_then(|mut file| {
                        use std::io::Read;
                        file.read_exact(&mut head)
                    })
                    .is_ok()
                    && &head == b"#!";
                !is_script
                    && std::process::Command::new(candidate)
                        .arg("--version")
                        .output()
                        .is_ok_and(|out| {
                            out.status.success()
                                && NodeRuntime::is_supported_node_version(&String::from_utf8_lossy(
                                    &out.stdout,
                                ))
                        })
            })
            .expect("a real non-script Node.js >= 22 binary must be installed for row 2954 test")
    };
    let real_node = fs::canonicalize(real_node).unwrap();
    let real_node_dir = real_node.parent().unwrap().to_path_buf();

    let root = temp_base().join(format!(
        "chariox-r2954-wrapper-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    fs::create_dir_all(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let _cleanup = Cleanup(root.clone());

    let wrapper_dir = root.join("wrapper-bin");
    fs::create_dir(&wrapper_dir).unwrap();
    fs::set_permissions(&wrapper_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let wrapper_node = wrapper_dir.join("node");
    let wrapper_script = format!("#!/bin/sh\nexec '{}' \"$@\"\n", real_node.display());
    fs::write(&wrapper_node, &wrapper_script).unwrap();
    fs::set_permissions(&wrapper_node, fs::Permissions::from_mode(0o755)).unwrap();

    let guest = r#"
export default {
  tools: {
    ping: async () => ({ ok: true }),
  },
};
"#;
    let tools_json = json!({
        "tools": [{
            "name": "ping",
            "description": "Returns ok",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }]
    });
    let app = InstalledNodeApp::new(
        "com.example.row2954",
        BROKER_CONTRACT_1_0,
        guest,
        tools_json,
        vec!["ping".into()],
        false,
    );

    // 1. Wrapper first on PATH, real Node second: discovery silently skips the wrapper and picks
    //    the real Node binary, and the contained App actually starts and answers tool calls.
    let direct_wrapper_probe = std::process::Command::new(&app.worker_bin)
        .args(["identity", "--node", wrapper_node.to_str().unwrap()])
        .output()
        .expect("running chariox-app-node-worker identity must succeed as a process");
    assert!(
        !direct_wrapper_probe.status.success(),
        "contained identity probe must reject the wrapper script directly"
    );

    let wrapper_then_real = std::env::join_paths([&wrapper_dir, &real_node_dir]).unwrap();
    let cold_start = std::time::Instant::now();
    let discovered = NodeRuntime::open_beside_dir(
        &app.worker_bin_dir,
        None,
        Some(wrapper_then_real.as_os_str()),
    )
    .expect("discovery must skip the wrapper script and accept the next real Node binary");
    let cold_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        discovered.node_binary(),
        real_node.as_path(),
        "discovery must pass over the wrapper script for the real Node binary"
    );
    let warm_start = std::time::Instant::now();
    let discovered_warm = NodeRuntime::open_beside_dir(
        &app.worker_bin_dir,
        None,
        Some(wrapper_then_real.as_os_str()),
    )
    .expect("cached discovery must succeed on repeat App start");
    let warm_ms = warm_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(discovered_warm.node_binary(), real_node.as_path());
    eprintln!("row_2954 probe timing: cold={cold_ms:.2}ms warm={warm_ms:.2}ms");

    let prepared = app.prepare_with_runtime(discovered, 256 * 1024 * 1024);
    let mut process = tokio::task::spawn_blocking(move || {
        WorkerProcess::spawn_blocking(prepared, WorkerLimits::default())
    })
    .await
    .unwrap()
    .expect("App worker must start with the discovered real Node binary");
    let channel = process.take_sdk_channel().unwrap();
    let broker = MockBroker::new();
    let (peer, _events, peer_task) =
        WorkerPeer::start(channel, broker.clone(), PeerLimits::default()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), broker.wait_ready())
        .await
        .expect("contained Node App must reach ready state");
    let res = invoke_tool(&peer, "ping", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(res, Outcome::Success(ref s) if s.result == json!({ "ok": true })),
        "App tool call must succeed: {res:?}"
    );

    // 2. Wrapper only on PATH: fails closed, reports NotFound + app_install_node_runtime_unavailable;
    //    running App stays healthy.
    let wrapper_only = std::env::join_paths([&wrapper_dir]).unwrap();
    let wrapper_only_err =
        NodeRuntime::open_beside_dir(&app.worker_bin_dir, None, Some(wrapper_only.as_os_str()))
            .err()
            .expect("wrapper-only PATH must be rejected by the contained probe");
    assert!(matches!(
        wrapper_only_err,
        AotError::Runtime | AotError::Incompatible
    ));
    assert_eq!(
        NodeRuntime::unavailable_for_error(&wrapper_only_err, &app.worker_bin, false),
        Some(NodeUnavailable::NotFound)
    );
    assert_eq!(
        NodeRuntime::open_error_code(&wrapper_only_err, Some(&app.worker_bin), false),
        "app_install_node_runtime_unavailable"
    );
    let probe_out = std::process::Command::new(&app.worker_bin)
        .args(["identity", "--node"])
        .arg(&wrapper_node)
        .output()
        .expect("worker identity probe should run");
    assert!(!probe_out.status.success());
    assert!(
        String::from_utf8_lossy(&probe_out.stderr).contains("APP_NODE_PROBE_UNUSABLE:"),
        "wrapper refusal must carry explicit APP_NODE_PROBE_UNUSABLE marker, got: {}",
        String::from_utf8_lossy(&probe_out.stderr)
    );
    let still_ok = invoke_tool(&peer, "ping", json!({}), Duration::from_secs(5)).await;
    assert!(
        matches!(still_ok, Outcome::Success(ref s) if s.result == json!({ "ok": true })),
        "already-running App must remain undisturbed after a failed probe: {still_ok:?}"
    );

    // 3. Explicit CHARIOX_NODE_BIN pointing at the wrapper fails closed even when real Node is
    //    on PATH (must never silently fall back), reporting Configured + app_install_node_configured_unusable.
    let configured_err = NodeRuntime::open_beside_dir(
        &app.worker_bin_dir,
        Some(wrapper_node.as_os_str()),
        Some(wrapper_then_real.as_os_str()),
    )
    .err()
    .expect("explicit CHARIOX_NODE_BIN wrapper must fail closed without falling back to PATH");
    assert!(matches!(
        configured_err,
        AotError::Runtime | AotError::Incompatible
    ));
    assert_eq!(
        NodeRuntime::unavailable_for_error(&configured_err, &app.worker_bin, true),
        Some(NodeUnavailable::Configured)
    );
    assert_eq!(
        NodeRuntime::open_error_code(&configured_err, Some(&app.worker_bin), true),
        "app_install_node_configured_unusable"
    );

    // 4. Replacing the wrapper at the same path with a real Node (and back) invalidates any
    //    cached probe answer immediately.
    fs::remove_file(&wrapper_node).unwrap();
    std::os::unix::fs::symlink(&real_node, &wrapper_node).unwrap();
    let replaced =
        NodeRuntime::open_beside_dir(&app.worker_bin_dir, None, Some(wrapper_only.as_os_str()))
            .expect("replacing the wrapper with a real Node at the same path must succeed");
    assert_eq!(replaced.node_binary(), real_node.as_path());

    fs::remove_file(&wrapper_node).unwrap();
    fs::write(&wrapper_node, &wrapper_script).unwrap();
    fs::set_permissions(&wrapper_node, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(
            NodeRuntime::open_beside_dir(&app.worker_bin_dir, None, Some(wrapper_only.as_os_str())),
            Err(AotError::Runtime | AotError::Incompatible)
        ),
        "replacing the real Node back with a wrapper must invalidate cache and reject it"
    );

    peer.close();
    let _ = peer_task.join().await;
    let _ = tokio::task::spawn_blocking(move || process.shutdown_blocking()).await;
}

#[test]
fn row_2954_transient_probe_failure_does_not_poison_unchanged_node_candidate() {
    use chariox_app_runtime::release_store::aot_cache::AotError;
    use sha2::{Digest, Sha256};

    let real_node = fs::canonicalize(find_node()).expect("canonical real node");
    let real_node_sha = format!(
        "sha256:{:x}",
        Sha256::digest(fs::read(&real_node).expect("read real node"))
    );

    let root = temp_base().join(format!(
        "chariox-r2954-transient-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    struct CleanupDir(PathBuf);
    impl Drop for CleanupDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = CleanupDir(root.clone());
    let worker_dir = root.join("bin");
    fs::create_dir_all(&worker_dir).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&worker_dir, fs::Permissions::from_mode(0o755)).unwrap();

    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let marker = root.join("failed-once");
    let identity_file = root.join("identity.json");
    let worker_src = root.join("transient_worker.rs");
    let worker_bin = worker_dir.join("chariox-app-node-worker");
    // Real native executable (required by /proc/self/fd exec on Linux) whose FileStamp stays
    // completely unchanged across both calls: first probe fails with a transient EAGAIN error
    // (no APP_NODE_PROBE_UNUSABLE marker), second probe returns the verified identity JSON.
    fs::write(
        &worker_src,
        format!(
            "use std::{{fs, path::Path, process::ExitCode}};\n\
             fn main() -> ExitCode {{\n\
                 let marker = Path::new({marker:?});\n\
                 if !marker.exists() {{\n\
                     fs::write(marker, b\"1\").unwrap();\n\
                     eprintln!(\"App Node worker: Resource temporarily unavailable (os error 11)\");\n\
                     return ExitCode::FAILURE;\n\
                 }}\n\
                 print!(\"{{}}\", fs::read_to_string({identity:?}).unwrap());\n\
                 ExitCode::SUCCESS\n\
             }}\n",
            marker = marker,
            identity = identity_file,
        ),
    )
    .unwrap();
    let compile_worker = std::process::Command::new(&rustc)
        .arg(&worker_src)
        .arg("-o")
        .arg(&worker_bin)
        .output()
        .expect("invoke rustc for transient worker fixture");
    assert!(
        compile_worker.status.success(),
        "rustc transient worker failed: {}",
        String::from_utf8_lossy(&compile_worker.stderr)
    );
    fs::set_permissions(&worker_bin, fs::Permissions::from_mode(0o555)).unwrap();

    let worker_sha = format!(
        "sha256:{:x}",
        Sha256::digest(fs::read(&worker_bin).expect("read compiled worker"))
    );
    fs::write(
        &identity_file,
        format!(
            "{{\"worker_build\":\"{worker_sha}\",\"node_version\":\"v22.0.0\",\"node_sha256\":\"{real_node_sha}\"}}\n"
        ),
    )
    .unwrap();

    let first_err = NodeRuntime::open(&worker_bin, &real_node)
        .err()
        .expect("first probe must fail transiently");
    assert!(
        matches!(first_err, AotError::Compile(ref stderr) if stderr.contains("Resource temporarily unavailable")),
        "transient spawn failure must propagate as AotError::Compile, got {first_err:?}"
    );
    assert_eq!(
        NodeRuntime::unavailable_for_error(&first_err, &worker_bin, false),
        None,
        "transient probe failure must not be reported as missing Node.js"
    );

    let retried = NodeRuntime::open(&worker_bin, &real_node)
        .expect("unchanged candidate must succeed on retry without negative-cache poisoning");
    assert_eq!(retried.node_binary(), real_node.as_path());

    // Also prove through the real chariox-app-node-worker binary that a signal-terminated
    // contained `node --version` propagates as AotError::Compile without negative caching.
    let signal_src = root.join("signal_node.rs");
    let signal_bin = worker_dir.join("node");
    fs::write(&signal_src, "fn main() { std::process::abort(); }\n").unwrap();
    let compile_signal = std::process::Command::new(&rustc)
        .arg(&signal_src)
        .arg("-o")
        .arg(&signal_bin)
        .output()
        .expect("invoke rustc for signal node fixture");
    assert!(
        compile_signal.status.success(),
        "rustc signal node failed: {}",
        String::from_utf8_lossy(&compile_signal.stderr)
    );
    fs::set_permissions(&signal_bin, fs::Permissions::from_mode(0o555)).unwrap();

    let real_worker = worker_binary();
    let _worker_cleanup = CleanupDir(real_worker.parent().unwrap().to_path_buf());
    let signal_err = NodeRuntime::open(&real_worker, &signal_bin)
        .err()
        .expect("signal-terminated probe must fail");
    assert!(
        matches!(signal_err, AotError::Compile(ref stderr) if stderr.contains("terminated by signal") && !stderr.contains("APP_NODE_PROBE_UNUSABLE:")),
        "signal exit must propagate as AotError::Compile without cacheable marker, got {signal_err:?}"
    );
    assert_eq!(
        NodeRuntime::unavailable_for_error(&signal_err, &real_worker, false),
        None
    );

    // Real contained probe through chariox-app-node-worker: an unchanged Node candidate exits 127
    // once (e.g. a shared library in `<prefix>/lib` is temporarily missing), then succeeds once
    // that sibling library returns without modifying the worker or Node file stamps.
    // Linux-only: this fixture checks `Path::exists()` on an unlinked `<prefix>/lib/libprobe_dep.so`
    // marker, which Linux bwrap exposes via the prefix bind while macOS Seatbelt only admits
    // declared Mach-O dylib dependencies collected by `collect_non_system_dylibs`.
    #[cfg(target_os = "linux")]
    {
        let prefix = root.join("node-prefix");
        let prefix_bin = prefix.join("bin");
        let prefix_lib = prefix.join("lib");
        fs::create_dir_all(&prefix_bin).unwrap();
        fs::create_dir_all(&prefix_lib).unwrap();
        fs::set_permissions(&prefix, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&prefix_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&prefix_lib, fs::Permissions::from_mode(0o755)).unwrap();

        let dep_lib = prefix_lib.join("libprobe_dep.so");
        let exit127_src = root.join("exit127_node.rs");
        let exit127_bin = prefix_bin.join("node");
        fs::write(
            &exit127_src,
            format!(
                "use std::path::Path;\n\
                 fn main() {{\n\
                     if !Path::new({dep:?}).exists() {{\n\
                         eprintln!(\"node: error while loading shared libraries: libprobe_dep.so: cannot open shared object file\");\n\
                         std::process::exit(127);\n\
                     }}\n\
                     println!(\"v22.22.1\");\n\
                 }}\n",
                dep = dep_lib,
            ),
        )
        .unwrap();
        let compile_exit127 = std::process::Command::new(&rustc)
            .arg(&exit127_src)
            .arg("-o")
            .arg(&exit127_bin)
            .output()
            .expect("invoke rustc for exit-127 node fixture");
        assert!(
            compile_exit127.status.success(),
            "rustc exit-127 node failed: {}",
            String::from_utf8_lossy(&compile_exit127.stderr)
        );
        fs::set_permissions(&exit127_bin, fs::Permissions::from_mode(0o555)).unwrap();

        let first_127 = NodeRuntime::open(&real_worker, &exit127_bin)
            .err()
            .expect("candidate missing its shared library must fail with exit 127");
        assert!(
            matches!(first_127, AotError::Incompatible),
            "exit 127 probe failure should map to AotError::Incompatible, got {first_127:?}"
        );

        // Restore only the sibling shared library; worker and Node binaries keep identical file stamps.
        fs::write(&dep_lib, b"restored-lib").unwrap();
        fs::set_permissions(&dep_lib, fs::Permissions::from_mode(0o644)).unwrap();

        let recovered = NodeRuntime::open(&real_worker, &exit127_bin).expect(
            "unchanged candidate that exited 127 once must succeed once its library returns",
        );
        assert_eq!(recovered.node_binary(), exit127_bin.as_path());
    }
}
