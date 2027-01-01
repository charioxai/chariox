// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::{cleanup, restarted_router, router_config, router_on, DaemonApp, Fixture};
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
use crate::session::{RuntimeProject, RuntimeProjectKind};
use http_body_util::{BodyExt, Full};
use hyper::{body::Bytes, server::conn::http1, service::service_fn, Response};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::convert::Infallible;
use tokio::net::TcpListener;

const GENERATOR: &str = "dev.chariox.upstream-watch";

fn catalog() -> Value {
    let events = ["updates.hour", "advisory.published", "advisory.updated"].map(|name| {
        json!({
            "event_type":name,"name":name,"version":2,"description":"Public update",
            "filter_schema":{"type":"object"},"required_scopes":[]
        })
    });
    json!({
        "schema_version":2, "generator_id":GENERATOR, "version":"0.3.0",
        "name":"Software updates","summary":"Public events","provider":"Public",
        "publisher":{"id":"dev.chariox","name":"Chariox"},
        "operator":{"id":"dev.chariox","name":"Chariox"},"verification":"chariox",
        "manifest_digest":"fixture","protocol_version":chariox_event_protocol::AEGS_MANAGEMENT_PROTOCOL_VERSION,
        "categories":[],"installed_count":0,"recommended":false,
        "authorization":{"kind":"none"},"events":events,"signature":{}
    })
}

fn archive_reply(path: &str, attempt: usize) -> Vec<u8> {
    use flate2::{write::GzEncoder, Compression};
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let fact = json!({"kind":"release","occurrence_id":"release:test","revision":"r1",
        "package":"pine-kit","versions":["2.4.1"],"ecosystem":"npm"});
    let line = format!("{fact}\n");
    let empty = format!("{:x}", Sha256::digest(b""));
    if path == "/public/index.json" {
        if attempt == 0 {
            return b"{}".to_vec();
        }
        return serde_json::to_vec(&json!({
            "hours":[{"hour":88,"sha256":format!("{:x}",Sha256::digest(line.as_bytes())),"count":1}],
            "warnings":{"hour":89,"count":0,"sha256":empty}
        })).unwrap();
    }
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    if path == "/public/88.gz" {
        if attempt == 2 {
            return b"truncated".to_vec();
        }
        gzip.write_all(line.as_bytes()).unwrap();
    } else {
        assert_eq!(path, format!("/public/warnings-89-{empty}.gz"));
    }
    gzip.finish().unwrap()
}

#[tokio::test]
async fn software_updates_first_follow_opens_one_public_connection_and_restores_the_notice() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let service = tokio::spawn(async move {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let handler = service_fn(|request: hyper::Request<hyper::body::Incoming>| {
                let sent = sent.clone();
                let attempts = &attempts;
                async move {
                    let path = request.uri().path().to_owned();
                    if path.starts_with("/public/") {
                        assert_eq!(request.method(), hyper::Method::GET);
                        assert!(request.uri().query().is_none());
                        assert!(!request.headers().contains_key("authorization"));
                    }
                    let body = request.into_body().collect().await.unwrap().to_bytes();
                    sent.send((path.clone(), body)).unwrap();
                    if path.starts_with("/public/") {
                        let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(
                            archive_reply(&path, attempt),
                        ))));
                    }
                    let reply = match path.as_str() {
                        "/v1/event-generators/dev.chariox.upstream-watch" => catalog(),
                        "/v1/authorizations" => {
                            json!({"generator_id":GENERATOR,"connection_id":"public-test","status":"ready"})
                        }
                        "/v1/connections/query" => json!({"connections":[{"generator_id":GENERATOR,
                            "connection_id":"public-test","status":"ready","updated_at_ms":1}]}),
                        "/v1/connections/inspect" => {
                            json!({"generator_id":GENERATOR,"connection_id":"public-test",
                            "lifecycle_state":"connected","scopes":[],"resources":[],"test_event_supported":false})
                        }
                        _ => panic!("unexpected feed request"),
                    };
                    Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(reply.to_string()))))
                }
            });
            http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(socket), handler)
                .await
                .unwrap();
        }
    });
    let mut f = Fixture::new();
    std::fs::write(
        f.root.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let (_, _, publication) = f.workflow("notify");
    let mut config = router_config(&f);
    config.event_registry_url = Some(url.clone());
    config.event_generator_management_targets.insert(
        GENERATOR.into(),
        crate::config::EventGeneratorManagementTarget {
            url,
            registry_discovered: false,
        },
    );
    let router = router_on(&mut f, DaemonApp::bootstrap(config).unwrap());
    let state = router.runtime_state();
    let project = RuntimeProject::new(
        "garden",
        "local",
        f.root.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    state
        .owned
        .session_store
        .restore_projects(vec![project.clone()]);
    let source = state
        .owned
        .software_updates_source("local", "garden")
        .unwrap();
    state.ensure_software_updates_connection().await.unwrap();
    assert!(
        seen.try_recv().is_err(),
        "opening the picker must not contact the service"
    );
    let request =
        serde_json::from_value::<LocalDaemonRequest>(json!({"AttachWorkflowNotification":{
            "session_id":f.session, "source_id":source.source_id, "publication_ref":publication
        }}))
        .unwrap();
    assert!(matches!(
        state
            .execute_workflow_notification_request(request, "local")
            .unwrap(),
        LocalDaemonResponse::WorkflowNotificationAttached { .. }
    ));
    state.ensure_software_updates_connection().await.unwrap();
    let summary = router.reconcile_pending_event_connections().await.unwrap();
    assert_eq!(summary.completed, 1);
    let mut starts = 0;
    while let Ok((path, body)) = seen.try_recv() {
        if path == "/v1/authorizations" {
            starts += 1;
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["generator_id"], GENERATOR);
            assert!(request["owner_id"].is_string());
            assert!(request
                .as_object()
                .unwrap()
                .keys()
                .all(|field| matches!(field.as_str(), "generator_id" | "owner_id" | "return_url")));
        }
        let text = std::str::from_utf8(&body).unwrap();
        assert!(!text.contains("garden") && !text.contains(&source.source_id));
    }
    assert_eq!(starts, 1);
    let initial = state.event_delivery_resumes("machine", "default").unwrap();
    let hour = initial[0]
        .routes
        .iter()
        .find(|r| r.endpoint_id == "updates.hour")
        .unwrap();
    state
        .accept_event_delivery(
            chariox_event_protocol::EventDeliveryEnvelope {
                delivery_id: "first".into(),
                binding_id: hour.binding_id.clone(),
                event_type: hour.endpoint_id.clone(),
                event_type_version: 2,
                occurrence_id: "hour:88".into(),
                occurred_at: "2027-01-01T10:00:00Z".into(),
                prompt: "Software updates".into(),
                data: Some(json!({"hour":88,"count":3,"sha256":"a".repeat(64)})),
                artifacts: vec![],
                metadata: json!({}),
                reply_context: None,
                expires_at_ms: crate::session::unix_epoch_ms() + 60_000,
            },
            "machine",
            "default",
        )
        .unwrap();
    let refresh = state.ensure_software_updates_connection().await;
    let (path, body) = seen
        .try_recv()
        .expect("a ready feed must fetch the public index");
    assert_eq!(path, "/public/index.json");
    assert!(body.is_empty());
    assert!(refresh.is_err(), "never accept a broken public index");
    assert_eq!(f.store.next_software_hour("local").unwrap(), None);
    assert!(
        state.ensure_software_updates_connection().await.is_err(),
        "never accept corrupt gzip"
    );
    assert_eq!(f.store.next_software_hour("local").unwrap(), None);
    assert!(f.candidates(false).is_empty());
    state.ensure_software_updates_connection().await.unwrap();
    assert_eq!(f.store.next_software_hour("local").unwrap(), Some(89));
    assert_eq!(f.candidates(false).len(), 1);
    state.ensure_software_updates_connection().await.unwrap();
    let mut downloaded = Vec::new();
    while let Ok((path, body)) = seen.try_recv() {
        assert!(body.is_empty());
        downloaded.push(path);
    }
    assert_eq!(
        downloaded
            .iter()
            .filter(|s| s.as_str() == "/public/88.gz")
            .count(),
        2
    );
    assert!(downloaded
        .iter()
        .any(|s| s.starts_with("/public/warnings-89-")));
    assert_eq!(f.candidates(false).len(), 1);
    drop((router, state));
    service.abort();
    let _ = service.await;
    let router = restarted_router(&mut f).await;
    let state = router.runtime_state();
    state.owned.session_store.restore_projects(vec![project]);
    assert_eq!(f.store.next_software_hour("local").unwrap(), Some(89));
    assert_eq!(f.store.announced_software_hour("local").unwrap(), Some(88));
    assert_eq!(
        state.event_delivery_resumes("machine", "default").unwrap(),
        initial
    );
    drop((router, state));
    cleanup(f);
}
