// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::tests::runtime_for;
use super::super::*;
use super::*;
use ed25519_dalek::{Signer, SigningKey};
use std::io::{BufRead, BufReader};

const PACKAGE_BYTES: usize = 400 * 1024;

fn respond(stream: &mut std::net::TcpStream, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// A signed Store on loopback with one App. Its package waits `answer_after` before the first byte,
/// then arrives in `chunk` steps every 20 ms; its bytes do not match the signed digest.
fn serve_store(answer_after: Duration, chunk: usize) -> UserStoreConfig {
    let signing = SigningKey::from_bytes(&[41; 32]);
    let key = base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().as_bytes());
    let now = crate::session::unix_epoch_ms();
    let publisher =
        serde_json::json!({ "id": "com.example", "name": "Example", "key_id": "progress" });
    let catalog = serde_json::to_vec(&serde_json::json!({
        "schema": STORE_CATALOG_SCHEMA,
        "generated_at_ms": now,
        "expires_at_ms": now + 300_000,
        "publisher": publisher,
        "apps": [{
            "app_id": "com.example.todo", "display_name": "Todo", "summary": "Tasks",
            "description": "Tasks", "category": "Productivity", "version": "1.0.0",
            "publisher": publisher, "min_kernel_protocol": 1, "runtime_engine": "node",
            "package_url": "/v1/packages/com.example.todo/1.0.0/todo.chariox-app",
            "package_sha256": format!("sha256:{}", "0".repeat(64)),
            "package_bytes": PACKAGE_BYTES,
        }],
    }))
    .unwrap();
    let signature =
        base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (catalog, signature) = (catalog.clone(), signature.clone());
            std::thread::spawn(move || {
                let mut request = BufReader::new(stream.try_clone().unwrap());
                let mut target = String::new();
                let _ = request.read_line(&mut target);
                let mut line = String::new();
                while request.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                if target.contains("/v1/catalog.json") {
                    respond(&mut stream, &catalog);
                } else if target.contains("/v1/catalog.sig") {
                    respond(&mut stream, signature.as_bytes());
                } else {
                    std::thread::sleep(answer_after);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {PACKAGE_BYTES}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes());
                    for part in vec![7u8; PACKAGE_BYTES].chunks(chunk) {
                        if stream.write_all(part).is_err() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            });
        }
    });
    UserStoreConfig {
        url: Some(url),
        publisher_id: Some("com.example".into()),
        key_id: Some("progress".into()),
        public_key_base64: Some(key),
    }
}

struct Machine {
    config: DaemonConfig,
    runtime: KernelRuntimeState,
}

impl Machine {
    fn new(store: UserStoreConfig) -> Self {
        *catalog_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let mut config = DaemonConfig::for_tests();
        config.user_config.store = store;
        let runtime = runtime_for(&config);
        Self { config, runtime }
    }

    async fn ask(
        &self,
        user: &str,
        request: StoreRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let request = LocalDaemonRequest::Store(request);
        let mut command = KernelCommand::from_local_request("store-progress", None, None, &request);
        command.caller.user_id = Some(user.into());
        let LocalDaemonRequest::Store(request) = &request else {
            unreachable!()
        };
        execute(&self.config, &self.runtime, &command, request).await
    }

    fn install(
        &self,
        request_id: &str,
    ) -> impl std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + '_ {
        self.ask(
            "alice",
            StoreRequest::Install {
                app_id: "com.example.todo".into(),
                version: None,
                request_id: request_id.into(),
                session_id: None,
            },
        )
    }

    async fn installs(&self, user: &str) -> Vec<StoreInstallProgress> {
        match self.ask(user, StoreRequest::Progress).await.unwrap() {
            LocalDaemonResponse::Store {
                result: StoreResponse::Progress { installs },
            } => installs,
            other => panic!("expected the running installs, got {other:?}"),
        }
    }

    async fn until(&self, what: &str, ready: impl Fn(&StoreInstallProgress) -> bool) {
        let limit = Instant::now() + Duration::from_secs(20);
        while !self.installs("alice").await.iter().any(&ready) {
            assert!(Instant::now() < limit, "never came: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn row_1419_an_install_reports_real_bytes_and_goes_on_after_its_page_is_gone() {
    let _guard = crate::env_lock::lock();
    let machine = Machine::new(serve_store(Duration::from_millis(400), 8 * 1024));
    assert!(machine.installs("alice").await.is_empty());

    // The page asks, sees the size stay unknown until the Store answers, then real bytes.
    let mut seen = Vec::new();
    {
        let request = machine.install("page-1");
        tokio::pin!(request);
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            tokio::select! {
                result = &mut request => panic!("ended before half of it arrived: {result:?}"),
                () = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
            assert!(Instant::now() < limit, "no bytes were reported");
            let Some(install) = machine.installs("alice").await.pop() else {
                continue;
            };
            assert_eq!(install.step, StoreInstallStep::Downloading);
            seen.push((install.received_bytes, install.total_bytes));
            if install.received_bytes as usize > PACKAGE_BYTES / 2 {
                break;
            }
        }
        // A reload: the request is dropped here.
    }
    assert_eq!(
        seen[0],
        (0, None),
        "nothing is known before the Store answers"
    );
    assert!(seen.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let steps: std::collections::BTreeSet<u64> = seen.iter().map(|(bytes, _)| *bytes).collect();
    assert!(steps.len() > 5, "the bytes grow in small steps: {steps:?}");
    assert!(seen
        .iter()
        .all(|(bytes, total)| (*bytes == 0 && total.is_none())
            || *total == Some(PACKAGE_BYTES as u64)));

    assert!(
        machine.installs("bob").await.is_empty(),
        "another person sees nothing of it"
    );
    machine
        .until("the whole package", |install| {
            install.received_bytes as usize == PACKAGE_BYTES
        })
        .await;
    machine
        .until("the end of the install", |install| {
            install.step == StoreInstallStep::Failed
        })
        .await;
    let ended = machine.installs("alice").await;
    assert_eq!(ended[0].failure.as_deref(), Some("store_digest_mismatch"));
}

#[tokio::test(flavor = "multi_thread")]
async fn row_1419_a_failed_install_is_replaced_by_the_next_try() {
    let _guard = crate::env_lock::lock();
    let machine = Machine::new(serve_store(Duration::ZERO, 128 * 1024));
    assert!(machine.install("first").await.is_err());
    let failed = machine.installs("alice").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].step, StoreInstallStep::Failed);

    let (_, ()) = tokio::join!(
        machine.install("second"),
        machine.until("the second try from zero", |install| {
            install.request_id == "second" && install.step == StoreInstallStep::Downloading
        })
    );
    let installs = machine.installs("alice").await;
    assert_eq!(installs.len(), 1, "the first try is gone: {installs:?}");
    assert_eq!(installs[0].request_id, "second");
}

#[test]
fn row_1419_an_install_that_stops_without_a_result_counts_as_failed() {
    let installs = StoreInstalls::default();
    drop(installs.begin("alice", "com.example.todo", "1.0.0", "r1"));
    let listed = installs.lock().entries[0].progress.clone();
    assert_eq!(listed.step, StoreInstallStep::Failed);
    assert_eq!(listed.failure.as_deref(), Some("store_install_failed"));
}

#[test]
fn row_2425_store_install_progress_never_reports_awaiting_approval_for_staged_library_install() {
    use crate::durable_state::app_installation_operations::InstallInput;
    use crate::durable_state::app_state::{fixture_event_catalog, fixture_event_package};
    use crate::runtime::app_operation_budget::AppOperationBudget;
    use chariox_app_package::{verify, VerificationPolicy};
    use chariox_app_runtime::installation::VerifiedInstallCandidate;

    let root = crate::test_support::TestTempDir::new("store-progress-row2425");
    let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
    fixture_event_catalog(&store);
    let (bytes, publisher) = fixture_event_package();
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    let trust = store
        .trusted_app_publisher("alice", "com.example", "state-key")
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&package, &trust).unwrap();
    let digest = candidate.release_metadata().package_digest.clone();
    let budget = || AppOperationBudget::from_supervisor(|| false);

    store
        .reserve_app_install(
            "alice",
            "store-req-1",
            InstallInput {
                asks_owner: false,
                source: AcquisitionSource::Library,
                expected_upload_digest: None,
                session_id: String::new(),
                upload_handle: format!("upload_{}", "a".repeat(64)),
                update: None,
                deployment: None,
                owner_turn_consent: None,
            },
            &digest,
            budget(),
        )
        .unwrap();
    store
        .complete_app_install_preparation("alice", "store-req-1", candidate, budget())
        .unwrap();

    let installs = StoreInstalls::default();
    let run = installs.begin("alice", "com.example.todo", "1.0.0", "store-req-1");
    run.handed_over();

    let listed = installs.read(&store, "alice");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].step,
        StoreInstallStep::Preparing,
        "staged Store install must not flash awaiting_approval before arm_app_install_review"
    );

    store.fence_writer().unwrap();
}

#[test]
fn row_2350_failed_auto_update_is_retained_past_keep_ended_until_updated() {
    let root = crate::test_support::TestTempDir::new("store-progress-row2350");
    let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
    crate::durable_state::app_state::fixture_event_catalog(&store);

    let installs = StoreInstalls::default();
    let run = installs.begin(
        "alice",
        "com.example.state",
        "2.0.0",
        "store-auto-update-deadbeef",
    );
    run.failed("store_digest_mismatch");
    // Backdate past KEEP_ENDED (300s): failed auto-update MUST remain readable while 1.0.0 is active.
    if let Some(entry) = installs.lock().entries.first_mut() {
        entry.ended = Instant::now().checked_sub(KEEP_ENDED + Duration::from_secs(60));
    }
    let retained = installs.read(&store, "alice");
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].step, StoreInstallStep::Failed);
    assert_eq!(
        retained[0].failure.as_deref(),
        Some("store_digest_mismatch")
    );

    // Once active release is at >= 2.0.0, the stale failed auto-update clears automatically.
    {
        let conn = rusqlite::Connection::open(store.path()).unwrap();
        let active_json: String = conn
            .query_row(
                "SELECT active_json FROM app_installations WHERE owner_id = 'alice' AND app_id = 'com.example.state'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut active: serde_json::Value = serde_json::from_str(&active_json).unwrap();
        active["release"]["version"] = serde_json::Value::String("2.0.0".into());
        conn.execute(
            "UPDATE app_installations SET active_json = ?1 WHERE owner_id = 'alice' AND app_id = 'com.example.state'",
            [serde_json::to_string(&active).unwrap()],
        )
        .unwrap();
    }
    assert!(
        installs.read(&store, "alice").is_empty(),
        "failed auto-update entry must clear once the App is updated to that version"
    );
    store.fence_writer().unwrap();
}
