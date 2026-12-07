//! `SyncPersonDoc` through the router, as clients send it: each client keeps its own cursor,
//! the kernel keeps only its entries and its sequence.
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::local::{LocalDaemonRequest, LocalDaemonResponse, SyncPersonDocRequest};
use crate::person_doc::{document_hash, Entry};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::{DaemonApp, DaemonConfig, DaemonError};

fn router(config: DaemonConfig) -> CommandRouter {
    let app = DaemonApp::bootstrap(config).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1)
}

fn entry(path: &str, ms: u64, value: Value) -> Value {
    json!({"by": "you", "op": "set", "path": path, "stamp": {"ms": ms, "n": 0, "r": "00000000000000aa"}, "value": value})
}

/// The owner's client: a caller with no user id acts for the kernel's owner.
async fn sync(router: &CommandRouter, after: u64, entries: &[Value]) -> (Vec<Value>, u64) {
    match sync_as(router, None, after, entries).await.unwrap() {
        LocalDaemonResponse::PersonDocSynced {
            entries, sequence, ..
        } => (entries, sequence),
        other => panic!("SyncPersonDoc answers PersonDocSynced, not {other:?}"),
    }
}

async fn sync_as(
    router: &CommandRouter,
    user: Option<&str>,
    after: u64,
    entries: &[Value],
) -> Result<LocalDaemonResponse, DaemonError> {
    let request = LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest {
        after,
        entries: entries.to_vec(),
    });
    let mut command = KernelCommand::from_local_request("person-doc-sync", None, None, &request);
    command.caller.user_id = user.map(str::to_owned);
    router.dispatch(command, request).await
}

fn code(error: &DaemonError) -> String {
    crate::transport::kernel_protocol::map_kernel_error(error).code
}

#[tokio::test]
async fn sync_carries_entries_both_ways_from_each_clients_cursor() {
    let router = router(DaemonConfig::for_tests());
    let (dusk, active, width) = (
        entry("themes.dusk.name", 1, json!("Dusk")),
        entry("appearance.active", 2, json!("dusk")),
        entry("layout.desktop.panel_width", 3, json!(320)),
    );
    // The laptop brings two entries; it has nothing to learn.
    assert_eq!(
        sync(&router, 0, &[dusk.clone(), active.clone()]).await,
        (vec![], 2)
    );
    // The phone brings its own and learns the laptop's, in the kernel's order.
    assert_eq!(
        sync(&router, 0, std::slice::from_ref(&width)).await,
        (vec![dusk, active], 3)
    );
    // The laptop, from its cursor, learns only the phone's.
    assert_eq!(sync(&router, 2, &[]).await, (vec![width], 3));
    assert_eq!(sync(&router, 3, &[]).await, (vec![], 3));
}

#[tokio::test]
async fn re_sending_held_entries_stores_nothing_and_takes_no_sequence() {
    let router = router(DaemonConfig::for_tests());
    let (dusk, active) = (
        entry("themes.dusk.name", 1, json!("Dusk")),
        entry("appearance.active", 2, json!("dusk")),
    );
    assert_eq!(
        sync(&router, 0, &[dusk.clone(), active.clone()]).await,
        (vec![], 2)
    );
    assert_eq!(
        sync(&router, 0, &[dusk.clone(), active.clone()]).await,
        (vec![], 2)
    );
    assert_eq!(
        sync(&router, 0, std::slice::from_ref(&dusk)).await,
        (vec![active.clone()], 2)
    );

    // Two entries with one stamp come only from a broken copy; every copy keeps the greater canonical form, as the engine does.
    let mut greater = dusk.clone();
    greater["by"] = json!("zed");
    let mut lesser = dusk.clone();
    lesser["by"] = json!("ada");
    assert_eq!(
        sync(&router, 2, std::slice::from_ref(&greater)).await,
        (vec![], 3)
    );
    assert_eq!(
        sync(&router, 0, std::slice::from_ref(&lesser)).await,
        (vec![active, greater], 3),
        "the lesser entry is not stored and the client learns the one the kernel keeps"
    );
}

#[tokio::test]
async fn a_refused_entry_refuses_the_whole_sync_and_names_its_path_and_code() {
    let router = router(DaemonConfig::for_tests());
    let refused = sync_as(
        &router,
        None,
        0,
        &[
            entry("appearance.active", 1, json!("dusk")),
            entry("themes.dusk.name", 2, json!(5)),
            entry("themes.dusk.colour", 3, json!("red")),
        ],
    )
    .await
    .unwrap_err();
    assert_eq!(code(&refused), "person_doc_entry_refused");
    let message = refused.to_string();
    for named in [
        r#"entry 1 ("themes.dusk.name") refused (value)"#,
        r#"entry 2 ("themes.dusk.colour") refused (path)"#,
    ] {
        assert!(message.contains(named), "{named} in: {message}");
    }
    assert!(!message.contains("entry 0"), "{message}");
    assert_eq!(
        sync(&router, 0, &[]).await,
        (vec![], 0),
        "nothing was stored"
    );
}

#[tokio::test]
async fn only_the_kernels_owner_may_sync() {
    let router = router(DaemonConfig::for_tests());
    let dusk = entry("themes.dusk.name", 1, json!("Dusk"));
    let refused = sync_as(
        &router,
        Some("someone-else"),
        0,
        std::slice::from_ref(&dusk),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&refused), "not_owner");
    assert_eq!(
        sync(&router, 0, &[]).await,
        (vec![], 0),
        "nothing was stored"
    );

    // A Room collaborator's web client over the relay is answered the same at the collaborator gate.
    let request = LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest {
        after: 0,
        entries: vec![dusk],
    });
    let collaborator =
        KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "test".into(),
            subject: "client-member".into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some("member".into()),
            public_key_thumbprint: None,
        }));
    let command = KernelCommand::from_local_request_with_caller(
        "person-doc-collaborator",
        KernelCommandSource::RelayClient,
        collaborator,
        None,
        None,
        &request,
    );
    let refused = router
        .authorize_relay_collaborator_request(&command, &request)
        .unwrap_err();
    assert_eq!(code(&refused), "not_owner");
}

#[tokio::test]
async fn the_kernels_entries_hash_as_the_engine_hashes_them() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/person-doc/merge-vectors.json"
    );
    let vectors: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let merges = vectors["merges"].as_array().unwrap();
    let parsed = |entries: &[Value]| -> Vec<Entry> {
        entries
            .iter()
            .map(|entry| Entry::parse(entry).unwrap())
            .collect()
    };
    let router = router(DaemonConfig::for_tests());
    let first = merges[0]["entries"].as_array().unwrap();
    sync(&router, 0, first).await;
    let (held, _) = sync(&router, 0, &[]).await;
    assert_eq!(
        document_hash(&parsed(&held)),
        merges[0]["hash"],
        "{}",
        merges[0]["name"]
    );

    // Every vector, one sync each: stamps shared across vectors settle as the engine settles them.
    let mut every = Vec::new();
    for vector in merges {
        let entries = vector["entries"].as_array().unwrap();
        sync(&router, 0, entries).await;
        every.extend(parsed(entries));
    }
    let (held, _) = sync(&router, 0, &[]).await;
    assert_eq!(document_hash(&parsed(&held)), document_hash(&every));
}

#[tokio::test]
async fn the_person_doc_survives_a_kernel_restart() {
    let config = DaemonConfig::for_tests();
    let (dusk, active) = (
        entry("themes.dusk.name", 1, json!("Dusk")),
        entry("appearance.active", 2, json!("dusk")),
    );
    {
        let router = router(config.clone());
        assert_eq!(
            sync(&router, 0, &[dusk.clone(), active.clone()]).await,
            (vec![], 2)
        );
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let app = loop {
        match DaemonApp::bootstrap(config.clone()) {
            Ok(app) => break app,
            // The first kernel's store is released when its writer has stopped.
            Err(DaemonError::LocalTransport {
                operation: "durable_state.acquire_owner",
                ..
            }) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(error) => panic!("the kernel restarts: {error}"),
        }
    };
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    assert_eq!(sync(&router, 0, &[]).await, (vec![dusk, active], 2));
    // The sequence goes on from where it stopped.
    let width = entry("layout.desktop.panel_width", 3, json!(320));
    assert_eq!(
        sync(&router, 2, std::slice::from_ref(&width)).await,
        (vec![], 3)
    );
}
