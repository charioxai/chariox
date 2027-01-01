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

async fn restart_pair(reverse: bool, stopped: bool) {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path();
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
    let boot = || real_kernel::start_binary(&binary, scratch, &env, None);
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
