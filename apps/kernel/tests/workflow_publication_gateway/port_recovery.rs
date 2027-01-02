// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::net::TcpListener;
use tokio::time::{sleep, timeout, Duration};

const HOST: &str = "127.0.0.1";

fn adjacent_ports() -> (TcpListener, TcpListener) {
    for _ in 0..100 {
        let first = TcpListener::bind((HOST, 0)).unwrap();
        let port = first.local_addr().unwrap().port();
        if let Some(next) = port.checked_add(1) {
            if let Ok(second) = TcpListener::bind((HOST, next)) {
                return (first, second);
            }
        }
    }
    panic!("no adjacent test ports");
}

async fn wait_for_port(port: u16) -> TcpListener {
    timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(listener) = TcpListener::bind((HOST, port)) {
                return listener;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("gateway must release its port on shutdown")
}

async fn restored(socket: &mut real_kernel::Socket, room: &str, id: &str) -> u16 {
    timeout(Duration::from_secs(25), async {
        loop {
            let item = get_publication_state(socket, room, id).await;
            if item["status"] == "running" {
                let url = item["open_url"].as_str().unwrap();
                let port = url::Url::parse(url).unwrap().port().unwrap();
                if let Some(health) = fetch_health_json(port).await {
                    assert_eq!(health["publication_id"], id);
                    return port;
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("publication did not recover")
}

fn installed_kernel(scratch: &Path) -> impl Fn() -> real_kernel::Kernel + '_ {
    for folder in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(folder)).unwrap();
    }
    let binary = install_kernel_layout(scratch, true);
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let env = [
        ("PATH", node_path(scratch)),
        ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
        ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
        ("CODEX_HOME", scratch.join("codex-home").into()),
    ];
    move || real_kernel::start_binary(&binary, scratch, &env, None)
}

async fn restart_pair(reverse: bool, stopped: bool) {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path();
    let boot = installed_kernel(scratch);
    let kernel = boot();
    let mut socket = connect(&kernel).await;
    let room = create_session(&mut socket, scratch).await;
    let left = create_extra_publication(&mut socket, &room, "orchard", "/orchard").await;
    let right = create_extra_publication(&mut socket, &room, "garden", "/garden").await;
    let (a, b) = if reverse {
        (right, left)
    } else {
        (left, right)
    };
    let (one, two) = adjacent_ports();
    let original = one.local_addr().unwrap().port();
    let kept = original + 1;
    for (id, listener) in [(&a, one), (&b, two)] {
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        request(
            &mut socket,
            json!({"ControlWorkflowPublicationRuntime":{
                "session_id":room, "publication_ref":id, "action":"start", "host":HOST, "port":port
            }}),
        )
        .await
        .unwrap();
        assert_eq!(
            fetch_health_json(port).await.unwrap()["publication_id"],
            id.as_str()
        );
    }
    if stopped {
        request(
            &mut socket,
            json!({"ControlWorkflowPublicationRuntime":{
                "session_id":room, "publication_ref":b, "action":"stop"
            }}),
        )
        .await
        .unwrap();
    }
    drop(socket);
    kernel.stop_keeping_state(Duration::from_secs(15)).await;
    let blocker = wait_for_port(original).await;
    drop(wait_for_port(kept).await);

    let kernel = boot();
    let mut socket = connect(&kernel).await;
    let moved = restored(&mut socket, &room, &a).await;
    assert_ne!(moved, original);
    assert_ne!(
        moved, kept,
        "recovery took another workflow's saved address"
    );
    if stopped {
        assert!(fetch_health_json(kept).await.is_none());
        assert_eq!(
            get_publication_state(&mut socket, &room, &b).await["status"],
            "stopped"
        );
    } else {
        assert_eq!(restored(&mut socket, &room, &b).await, kept);
        assert_eq!(fetch_health_json(kept).await.unwrap()["publication_id"], b);
    }
    if stopped {
        // Even a direct restart request cannot take a stopped neighbour's address.
        let refusal = request(
            &mut socket,
            json!({"ControlWorkflowPublicationRuntime":{
                "session_id":room, "publication_ref":a, "action":"restart", "host":HOST, "port":kept
            }}),
        )
        .await
        .expect_err("the port still belongs to the stopped workflow");
        assert!(
            refusal
                .to_string()
                .contains("belongs to another published workflow"),
            "{refusal}"
        );
        assert_eq!(fetch_health_json(moved).await.unwrap()["publication_id"], a);
    }
    drop(socket);
    kernel.stop_keeping_state(Duration::from_secs(15)).await;
    drop(wait_for_port(moved).await);
    drop(wait_for_port(kept).await);
    drop(blocker);
    let kernel = boot();
    let mut socket = connect(&kernel).await;
    assert_eq!(
        restored(&mut socket, &room, &a).await,
        original,
        "a temporary port must not replace the original"
    );
    if stopped {
        assert!(fetch_health_json(kept).await.is_none());
        request(
            &mut socket,
            json!({"ControlWorkflowPublicationRuntime":{
                "session_id":room, "publication_ref":b, "action":"start"
            }}),
        )
        .await
        .unwrap();
    }
    assert_eq!(restored(&mut socket, &room, &b).await, kept);
}

#[tokio::test]
async fn first_port_taken() {
    restart_pair(false, false).await;
}
#[tokio::test]
async fn first_port_taken_reverse_order() {
    restart_pair(true, false).await;
}
#[tokio::test]
async fn first_port_taken_neighbour_stopped() {
    restart_pair(false, true).await;
}
#[tokio::test]
async fn first_port_taken_neighbour_stopped_reverse_order() {
    restart_pair(true, true).await;
}

// Seed the stopped fixture directly. The public start operation now refuses
// to assign a port already stored for a different publication.
fn seed_port(scratch: &Path, id: &str, port: u16, last_listener: bool) {
    let db = rusqlite::Connection::open(scratch.join("home/.chariox/state/kernel.db")).unwrap();
    let deployment = json!({
        "kind":"local_runtime", "desired_state":"running", "status":"starting",
        "host":HOST, "port":port, "local_url":last_listener.then(||format!("http://{HOST}:{port}"))
    });
    assert_eq!(db.execute(
        "UPDATE durable_workflow_hot_entities SET payload_json=json_set(payload_json, '$.deployment', json(?1))
         WHERE entity_kind='publication' AND entity_id=?2",
        rusqlite::params![deployment.to_string(), id],
    ).unwrap(), 1);
}

async fn duplicate_saved_port(last_listener: bool) {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path();
    let boot = installed_kernel(scratch);
    let kernel = boot();
    let mut socket = connect(&kernel).await;
    let room = create_session(&mut socket, scratch).await;
    let older = create_extra_publication(&mut socket, &room, "orchard", "/orchard").await;
    let newer = create_extra_publication(&mut socket, &room, "garden", "/garden").await;
    drop(socket);
    kernel.stop_keeping_state(Duration::from_secs(15)).await;
    let (one, two) = adjacent_ports();
    let port = one.local_addr().unwrap().port();
    seed_port(scratch, &older, port, false);
    seed_port(scratch, &newer, port, last_listener);
    let (owner, moved) = if last_listener {
        (newer, older)
    } else {
        (older, newer)
    };
    drop((one, two));
    for _ in 0..2 {
        let kernel = boot();
        let mut socket = connect(&kernel).await;
        assert_eq!(
            restored(&mut socket, &room, &owner).await,
            port,
            "one owner keeps the duplicated port"
        );
        assert_eq!(restored(&mut socket, &room, &moved).await, port + 1);
        assert_eq!(
            get_publication_state(&mut socket, &room, &moved).await["deployment"]["port"],
            port + 1,
            "the replacement must be saved"
        );
        drop(socket);
        kernel.stop_keeping_state(Duration::from_secs(15)).await;
        drop(wait_for_port(port).await);
        drop(wait_for_port(port + 1).await);
    }
}

#[tokio::test]
async fn saved_collision_prefers_last_listener() {
    duplicate_saved_port(true).await;
}

#[tokio::test]
async fn saved_collision_without_listener_prefers_oldest() {
    duplicate_saved_port(false).await;
}

#[tokio::test]
async fn saved_port_is_shared_with_deployment_copy() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path();
    let boot = installed_kernel(scratch);
    let kernel = boot();
    let mut socket = connect(&kernel).await;
    let room = create_session(&mut socket, scratch).await;
    let source = create_extra_publication(&mut socket, &room, "orchard", "/orchard").await;
    let copy = create_session(&mut socket, scratch).await;
    assert_ne!(room, copy);
    drop(socket);
    kernel.stop_keeping_state(Duration::from_secs(15)).await;
    let (one, two) = adjacent_ports();
    let port = one.local_addr().unwrap().port();
    seed_port(scratch, &source, port, true);
    {
        let db = rusqlite::Connection::open(scratch.join("home/.chariox/state/kernel.db")).unwrap();
        assert_eq!(
            db.execute(
                "INSERT INTO durable_workflow_hot_entities
             (owner_id, session_id, entity_kind, entity_id, updated_at_ms, payload_json)
             SELECT owner_id, ?1, entity_kind, entity_id, updated_at_ms,
             json_set(payload_json, '$.session_id', ?1, '$.runtime_materialization',
                      json_object('key','deployment:orchard:release','agent_id_map',json('{}')))
             FROM durable_workflow_hot_entities WHERE entity_kind='publication' AND entity_id=?2",
                rusqlite::params![copy, source],
            )
            .unwrap(),
            1
        );
    }
    drop((one, two));
    let kernel = boot();
    let mut socket = connect(&kernel).await;
    assert_eq!(
        restored(&mut socket, &room, &source).await,
        port,
        "copy claimed its source address"
    );
    request(&mut socket,json!({"ControlWorkflowPublicationRuntime":{
        "session_id":room, "publication_ref":source, "action":"restart", "host":HOST, "port":port
    }})).await.expect("a copy does not block the source's explicit restart");
    assert_eq!(restored(&mut socket, &room, &source).await, port);
    drop(socket);
    kernel.stop_keeping_state(Duration::from_secs(15)).await;
}
