// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3009: a kernel installed in a release layout (no `chariox-cli`, no `pnpm`,
//! no source checkout) starts a published workflow address directly from the
//! packed `workflow-publication-main.mjs` with `node`, hands it a one-shot host
//! token, and returns one plain sentence without paths or commands when missing.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::json;

#[path = "support/real_kernel.rs"]
mod real_kernel;
use real_kernel::{connect, create_session, node_path, request};

const STUB_GATEWAY: &str = include_str!("workflow_publication_gateway/stub_gateway.mjs");
const FAKE_CODEX: &str = include_str!("hot_reload/fake_codex.py");

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
}

fn install_kernel_layout(scratch: &Path, include_gateway: bool) -> std::path::PathBuf {
    let install = scratch.join("install");
    let bin_dir = install.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let kernel_src = std::env::var_os("CHARIOX_TEST_KERNEL_BINARY")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_BIN_EXE_chariox-kernel")));
    let kernel_dst = bin_dir.join("chariox-kernel");
    if std::fs::hard_link(&kernel_src, &kernel_dst).is_err() {
        std::fs::copy(&kernel_src, &kernel_dst).unwrap();
    }
    if include_gateway {
        let gateway_dir = install.join("share/chariox/agent-trigger-gateway");
        std::fs::create_dir_all(&gateway_dir).unwrap();
        std::fs::write(
            gateway_dir.join("workflow-publication-main.mjs"),
            STUB_GATEWAY,
        )
        .unwrap();
    }
    kernel_dst
}

async fn create_published_workflow(socket: &mut real_kernel::Socket, session_id: &str) -> String {
    let spawned = request(
        socket,
        json!({"SpawnAgent": {"session_id": session_id, "alias": "worker",
            "provider": "codex", "model": "gpt-6-luna", "effort": "low",
            "worktree_id": null, "no_subscribe": true}}),
    )
    .await
    .unwrap();
    let agent_id = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_workflow = request(
        socket,
        json!({"CreateWorkflow": {"session_id": session_id, "alias": "intake-flow"}}),
    )
    .await
    .unwrap();
    let workflow_id = created_workflow["WorkflowCreated"]["workflow"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let added_node = request(
        socket,
        json!({"AddWorkflowNode": {"session_id": session_id, "workflow_ref": workflow_id, "agent_id": agent_id}}),
    )
    .await
    .unwrap();
    let node_id = added_node["WorkflowNodeAdded"]["node"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_endpoint = request(
        socket,
        json!({"CreateWorkflowEndpoint": {"session_id": session_id, "workflow_ref": workflow_id, "entry_node_id": node_id, "alias": "entry"}}),
    )
    .await
    .unwrap();
    let endpoint_id = created_endpoint["WorkflowEndpointCreated"]["endpoint"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_pub = request(
        socket,
        json!({"CreateWorkflowPublication": {
            "session_id": session_id,
            "workflow_ref": workflow_id,
            "endpoint_ref": endpoint_id,
            "alias": "intake",
            "kind": "ingress",
            "route": "/intake",
            "methods": ["POST"]
        }}),
    )
    .await
    .unwrap();
    created_pub["WorkflowPublicationCreated"]["publication"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn release_layout_starts_published_workflow_without_chariox_cli_or_pnpm() {
    let scratch = std::env::temp_dir().join(format!("wpg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    let installed_kernel = install_kernel_layout(&scratch, true);
    let trap_marker = scratch.join("trap-invoked");
    write_executable(
        &scratch.join("bin/pnpm"),
        &format!(
            "#!/bin/sh\necho pnpm >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    write_executable(
        &scratch.join("bin/chariox-cli"),
        &format!(
            "#!/bin/sh\necho cli >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let node_dirs = node_path(&scratch);
    let path_with_node = std::env::join_paths(
        std::iter::once(scratch.join("bin")).chain(std::env::split_paths(&node_dirs)),
    )
    .unwrap();
    let kernel = real_kernel::start_binary(
        &installed_kernel,
        &scratch,
        &[
            ("PATH", path_with_node),
            ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
            ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
            ("CODEX_HOME", scratch.join("codex-home").into()),
        ],
        None,
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut socket = connect(&kernel).await;
            let session_id = create_session(&mut socket, &scratch).await;
            let publication_id = create_published_workflow(&mut socket, &session_id).await;
            let started = request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "start",
                    "host": "127.0.0.1"
                }}),
            )
            .await
            .expect("starting published workflow in release layout must succeed");
            let local_url = started["WorkflowPublicationRuntimeControlled"]["local_url"]
                .as_str()
                .expect("started publication must report local_url");
            let port: u16 = local_url
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches('/')
                .parse()
                .expect("local_url port");

            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect to publication gateway");
            stream
                .write_all(
                    format!(
                        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            let body = String::from_utf8_lossy(&bytes);
            assert!(
                body.starts_with("HTTP/1.1 200") && body.contains(&publication_id),
                "unexpected /health response: {body}"
            );

            request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "stop"
                }}),
            )
            .await
            .expect("stopping published workflow must succeed");
        });

    assert!(
        !trap_marker.exists(),
        "kernel must never invoke pnpm or chariox-cli when starting a workflow publication gateway"
    );
    let leftovers: Vec<_> = std::fs::read_dir(scratch.join("tmp"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| {
            name.to_string_lossy()
                .starts_with("chariox-workflow-publication-auth")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "no credential file is left behind: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn missing_workflow_publication_gateway_returns_one_plain_sentence() {
    let scratch = std::env::temp_dir().join(format!("wpg-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    let installed_kernel = install_kernel_layout(&scratch, false);
    let trap_marker = scratch.join("trap-invoked");
    write_executable(
        &scratch.join("bin/pnpm"),
        &format!(
            "#!/bin/sh\necho pnpm >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    write_executable(
        &installed_kernel.parent().unwrap().join("chariox-cli"),
        &format!(
            "#!/bin/sh\necho cli >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let node_dirs = node_path(&scratch);
    let path_with_traps = std::env::join_paths(
        std::iter::once(scratch.join("bin")).chain(std::env::split_paths(&node_dirs)),
    )
    .unwrap();
    let kernel = real_kernel::start_binary(
        &installed_kernel,
        &scratch,
        &[
            ("PATH", path_with_traps),
            (
                "CHARIOX_WORKFLOW_PUBLICATION_GATEWAY_ENTRY",
                scratch.join("missing/workflow-publication-main.mjs").into(),
            ),
            ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
            ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
            ("CODEX_HOME", scratch.join("codex-home").into()),
        ],
        None,
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut socket = connect(&kernel).await;
            let session_id = create_session(&mut socket, &scratch).await;
            let publication_id = create_published_workflow(&mut socket, &session_id).await;
            let refused = request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "start",
                    "host": "127.0.0.1"
                }}),
            )
            .await
            .expect_err("missing gateway must refuse start");
            let text = refused.to_string();
            assert!(
                text.contains("This machine's Chariox is incomplete. Update it."),
                "expected plain missing-server sentence, got: {text}"
            );
            assert!(
                !text.contains("chariox-cli")
                    && !text.contains("CHARIOX_")
                    && !text.contains(&scratch.display().to_string()),
                "error must contain no command, env var, or path: {text}"
            );
            let failed_state =
                get_publication_state(&mut socket, &session_id, &publication_id).await;
            assert_eq!(failed_state["status"].as_str(), Some("stopped"));
            assert!(failed_state["open_url"].is_null());
            assert_eq!(
                failed_state["runtime_last_error"].as_str(),
                Some("This machine's Chariox is incomplete. Update it.")
            );
        });
    assert!(
        !trap_marker.exists(),
        "kernel must never invoke pnpm or chariox-cli when the gateway is missing"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn release_layout_starts_schedule_only_publication_and_waits_for_auth_token_consumption() {
    let scratch = std::env::temp_dir().join(format!("wpg-sched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    let installed_kernel = install_kernel_layout(&scratch, true);
    let auth_marker = scratch.join("auth-ok");
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let node_dirs = node_path(&scratch);
    let path_with_node = std::env::join_paths(
        std::iter::once(scratch.join("bin")).chain(std::env::split_paths(&node_dirs)),
    )
    .unwrap();
    let kernel = real_kernel::start_binary(
        &installed_kernel,
        &scratch,
        &[
            ("PATH", path_with_node),
            ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
            ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
            ("CODEX_HOME", scratch.join("codex-home").into()),
            ("CHARIOX_TEST_AUTH_DELAY_MS", "250".into()),
            ("CHARIOX_TEST_AUTH_OK_MARKER", auth_marker.clone().into()),
        ],
        None,
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut socket = connect(&kernel).await;
            let session_id = create_session(&mut socket, &scratch).await;
            let spawned = request(
                &mut socket,
                json!({"SpawnAgent": {"session_id": session_id, "alias": "worker",
                    "provider": "codex", "model": "gpt-6-luna", "effort": "low",
                    "worktree_id": null, "no_subscribe": true}}),
            )
            .await
            .unwrap();
            let agent_id = spawned["AgentSpawned"]["agent"]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let created_workflow = request(
                &mut socket,
                json!({"CreateWorkflow": {"session_id": session_id, "alias": "sched-flow"}}),
            )
            .await
            .unwrap();
            let workflow_id = created_workflow["WorkflowCreated"]["workflow"]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let added_node = request(
                &mut socket,
                json!({"AddWorkflowNode": {"session_id": session_id, "workflow_ref": workflow_id, "agent_id": agent_id}}),
            )
            .await
            .unwrap();
            let node_id = added_node["WorkflowNodeAdded"]["node"]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let created_endpoint = request(
                &mut socket,
                json!({"CreateWorkflowEndpoint": {"session_id": session_id, "workflow_ref": workflow_id, "entry_node_id": node_id, "alias": "entry"}}),
            )
            .await
            .unwrap();
            let endpoint_id = created_endpoint["WorkflowEndpointCreated"]["endpoint"]["id"]
                .as_str()
                .unwrap()
                .to_string();
            request(
                &mut socket,
                json!({"CreateWorkflowSchedule": {
                    "session_id": session_id,
                    "workflow_ref": workflow_id,
                    "endpoint_ref": endpoint_id,
                    "queue_ref": "default",
                    "trigger": {"kind": "interval", "every_seconds": 300},
                    "invocation_prompt": "scheduled prompt",
                    "overlap_policy": "skip",
                    "max_runs_configured": false
                }}),
            )
            .await
            .expect("schedule should be created");
            let created_pub = request(
                &mut socket,
                json!({"CreateWorkflowPublication": {
                    "session_id": session_id,
                    "workflow_ref": workflow_id,
                    "endpoint_ref": endpoint_id,
                    "queue_ref": "default",
                    "alias": "scheduled",
                    "kind": "schedule_only"
                }}),
            )
            .await
            .expect("schedule_only publication should be created");
            let publication_id = created_pub["WorkflowPublicationCreated"]["publication"]["id"]
                .as_str()
                .unwrap()
                .to_string();

            request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "start",
                    "host": "127.0.0.1"
                }}),
            )
            .await
            .expect("starting schedule_only publication must wait for auth token consumption");

            // Give the child a brief beat after unlinking the token file to finish its WS auth check.
            for _ in 0..20 {
                if auth_marker.exists() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert!(
                auth_marker.exists(),
                "no-ingress publication gateway must read the one-shot auth file before the kernel removes it"
            );

            request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "stop"
                }}),
            )
            .await
            .expect("stopping schedule_only publication must succeed");
        });
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn release_layout_starts_real_packed_workflow_publication_server_with_auth_token() {
    let scratch = std::env::temp_dir().join(format!("wpg-real-packed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record", "packed"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }

    let packed_gateway = if let Some(explicit) =
        std::env::var_os("CHARIOX_TEST_WORKFLOW_PUBLICATION_GATEWAY_BUNDLE")
    {
        std::path::PathBuf::from(explicit)
    } else {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        if !repo_root.join("apps/server/dist/index.js").is_file() {
            if std::env::var_os("CHARIOX_REQUIRE_PACKED_WORKFLOW_GATEWAY").is_some() {
                panic!(
                    "real packed gateway required, but {} is missing",
                    repo_root.join("apps/server/dist/index.js").display()
                );
            }
            let _ = std::fs::remove_dir_all(&scratch);
            return;
        }
        let status = std::process::Command::new("node")
            .arg(repo_root.join("scripts/build-agent-trigger-gateway.mjs"))
            .arg("--output")
            .arg(scratch.join("packed"))
            .arg("--skip-compile")
            .current_dir(repo_root)
            .status()
            .expect("pack workflow-publication-main.mjs");
        assert!(status.success(), "build-agent-trigger-gateway.mjs failed");
        scratch.join("packed/workflow-publication-main.mjs")
    };
    assert!(
        packed_gateway.is_file(),
        "missing packed workflow-publication-main.mjs at {}",
        packed_gateway.display()
    );

    let installed_kernel = install_kernel_layout(&scratch, false);
    let gateway_dir = scratch.join("install/share/chariox/agent-trigger-gateway");
    std::fs::create_dir_all(&gateway_dir).unwrap();
    std::fs::copy(
        &packed_gateway,
        gateway_dir.join("workflow-publication-main.mjs"),
    )
    .unwrap();

    let trap_marker = scratch.join("trap-invoked");
    write_executable(
        &scratch.join("bin/pnpm"),
        &format!(
            "#!/bin/sh\necho pnpm >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    write_executable(
        &scratch.join("bin/chariox-cli"),
        &format!(
            "#!/bin/sh\necho cli >> {}\nexit 99\n",
            trap_marker.display()
        ),
    );
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let node_dirs = node_path(&scratch);
    let path_with_node = std::env::join_paths(
        std::iter::once(scratch.join("bin")).chain(std::env::split_paths(&node_dirs)),
    )
    .unwrap();
    let kernel = real_kernel::start_binary(
        &installed_kernel,
        &scratch,
        &[
            ("PATH", path_with_node),
            ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
            ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
            ("CODEX_HOME", scratch.join("codex-home").into()),
        ],
        None,
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut socket = connect(&kernel).await;
            let session_id = create_session(&mut socket, &scratch).await;
            let publication_id = create_published_workflow(&mut socket, &session_id).await;
            let started = request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "start",
                    "host": "127.0.0.1"
                }}),
            )
            .await
            .expect("real packed workflow-publication-main.mjs must start with one-shot auth token");
            let local_url = started["WorkflowPublicationRuntimeControlled"]["local_url"]
                .as_str()
                .expect("started publication must report local_url");
            let port: u16 = local_url
                .trim_start_matches("http://127.0.0.1:")
                .trim_end_matches('/')
                .parse()
                .expect("local_url port");

            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect to real packed publication server");
            stream
                .write_all(
                    format!(
                        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            let body = String::from_utf8_lossy(&bytes);
            assert!(
                body.starts_with("HTTP/1.1 200") && body.contains("\"status\":\"ok\""),
                "unexpected real packed /health response: {body}"
            );

            request(
                &mut socket,
                json!({"ControlWorkflowPublicationRuntime": {
                    "session_id": session_id,
                    "publication_ref": publication_id,
                    "action": "stop"
                }}),
            )
            .await
            .expect("stopping real packed publication server must succeed");
        });

    assert!(
        !trap_marker.exists(),
        "kernel must never invoke pnpm or chariox-cli when starting real packed workflow-publication-main.mjs"
    );
    let leftovers: Vec<_> = std::fs::read_dir(scratch.join("tmp"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| {
            name.to_string_lossy()
                .starts_with("chariox-workflow-publication-auth")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "one-shot auth token file must be consumed and cleaned up: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}

async fn create_extra_publication(
    socket: &mut real_kernel::Socket,
    session_id: &str,
    alias: &str,
    route: &str,
) -> String {
    let spawned = request(
        socket,
        json!({"SpawnAgent": {"session_id": session_id, "alias": format!("worker-{alias}"),
            "provider": "codex", "model": "gpt-6-luna", "effort": "low",
            "worktree_id": null, "no_subscribe": true}}),
    )
    .await
    .unwrap();
    let agent_id = spawned["AgentSpawned"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_workflow = request(
        socket,
        json!({"CreateWorkflow": {"session_id": session_id, "alias": format!("flow-{alias}")}}),
    )
    .await
    .unwrap();
    let workflow_id = created_workflow["WorkflowCreated"]["workflow"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let added_node = request(
        socket,
        json!({"AddWorkflowNode": {"session_id": session_id, "workflow_ref": workflow_id, "agent_id": agent_id}}),
    )
    .await
    .unwrap();
    let node_id = added_node["WorkflowNodeAdded"]["node"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_endpoint = request(
        socket,
        json!({"CreateWorkflowEndpoint": {"session_id": session_id, "workflow_ref": workflow_id, "entry_node_id": node_id, "alias": "entry"}}),
    )
    .await
    .unwrap();
    let endpoint_id = created_endpoint["WorkflowEndpointCreated"]["endpoint"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created_pub = request(
        socket,
        json!({"CreateWorkflowPublication": {
            "session_id": session_id,
            "workflow_ref": workflow_id,
            "endpoint_ref": endpoint_id,
            "alias": alias,
            "kind": "ingress",
            "route": route,
            "methods": ["POST"]
        }}),
    )
    .await
    .unwrap();
    created_pub["WorkflowPublicationCreated"]["publication"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn fetch_health_json(port: u16) -> Option<serde_json::Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    stream
        .write_all(
            format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .ok()?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if !text.starts_with("HTTP/1.1 200") {
        return None;
    }
    let (_, body) = text.split_once("\r\n\r\n")?;
    serde_json::from_str(body).ok()
}

async fn get_publication_state(
    socket: &mut real_kernel::Socket,
    session_id: &str,
    publication_id: &str,
) -> serde_json::Value {
    let state = request(
        socket,
        json!({"GetSessionState": {"session_id": session_id}}),
    )
    .await
    .expect("GetSessionState");
    state["SessionState"]["session"]["workflow_publications"]
        .as_array()
        .expect("workflow_publications array")
        .iter()
        .find(|item| item["id"].as_str() == Some(publication_id))
        .cloned()
        .expect("publication present in session state")
}

const LAUNCH_IN_PROGRESS_ERROR: &str = "local transport `start workflow publication runtime` failed: publication runtime launch is already in progress";

fn is_retryable_launch_in_progress(error: &serde_json::Value) -> bool {
    error["code"].as_str() == Some("local_transport_error")
        && error["message"].as_str() == Some(LAUNCH_IN_PROGRESS_ERROR)
        && error["retryable"].as_bool() == Some(true)
}

async fn repeat_start_after_recovery(
    socket: &mut real_kernel::Socket,
    session_id: &str,
    publication_ref: &str,
    deadline: std::time::Instant,
) -> Result<serde_json::Value, serde_json::Value> {
    loop {
        match request(
            socket,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": publication_ref,
                "action": "start",
                "host": "127.0.0.1"
            }}),
        )
        .await
        {
            Ok(response) => return Ok(response),
            Err(error)
                if is_retryable_launch_in_progress(&error)
                    && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn repeat_start_retry_predicate_only_matches_retryable_launch_in_progress() {
    assert!(is_retryable_launch_in_progress(&json!({
        "code": "local_transport_error",
        "message": LAUNCH_IN_PROGRESS_ERROR,
        "retryable": true,
    })));
    assert!(!is_retryable_launch_in_progress(&json!({
        "code": "local_transport_error",
        "message": LAUNCH_IN_PROGRESS_ERROR,
        "retryable": false,
    })));
    assert!(!is_retryable_launch_in_progress(&json!({
        "code": "local_transport_error",
        "message": "local transport `start workflow publication runtime` failed: port in use",
        "retryable": true,
    })));
    assert!(!is_retryable_launch_in_progress(&json!({
        "code": "kernel_request_failed",
        "message": LAUNCH_IN_PROGRESS_ERROR,
        "retryable": true,
    })));
}

#[test]
fn published_workflows_recover_across_real_kernel_restart() {
    let scratch = std::env::temp_dir().join(format!("wpg-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    let installed_kernel = install_kernel_layout(&scratch, true);
    let gateway_file =
        scratch.join("install/share/chariox/agent-trigger-gateway/workflow-publication-main.mjs");
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    write_executable(
        &scratch.join("bin/codex"),
        &format!(
            "#!/bin/sh\nexec python3 {} \"$@\"\n",
            scratch.join("fake_codex.py").display()
        ),
    );
    let node_dirs = node_path(&scratch);
    let path_with_node = std::env::join_paths(
        std::iter::once(scratch.join("bin")).chain(std::env::split_paths(&node_dirs)),
    )
    .unwrap();
    let base_env: Vec<(&str, std::ffi::OsString)> = vec![
        ("PATH", path_with_node.clone()),
        ("CHARIOX_CODEX_BIN", scratch.join("bin/codex").into()),
        ("CHARIOX_FAKE_CODEX_RECORD", scratch.join("record").into()),
        ("CODEX_HOME", scratch.join("codex-home").into()),
    ];

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        // 1. Start kernel #1 and launch two publications (pub_on, pub_taken) + stop a third (pub_off).
        let kernel1 = real_kernel::start_binary(&installed_kernel, &scratch, &base_env, None);
        let mut socket1 = connect(&kernel1).await;
        let session_id = create_session(&mut socket1, &scratch).await;
        let pub_on = create_extra_publication(&mut socket1, &session_id, "stay-on", "/stay-on").await;
        let pub_taken =
            create_extra_publication(&mut socket1, &session_id, "port-taken", "/port-taken").await;
        let pub_off = create_extra_publication(&mut socket1, &session_id, "stay-off", "/stay-off").await;

        let started_on = request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "action": "start",
                "host": "127.0.0.1"
            }}),
        )
        .await
        .expect("start pub_on");
        let url_on = started_on["WorkflowPublicationRuntimeControlled"]["local_url"]
            .as_str()
            .unwrap()
            .to_string();
        let port_on: u16 = url_on
            .trim_start_matches("http://127.0.0.1:")
            .trim_end_matches('/')
            .parse()
            .unwrap();

        let started_taken = request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_taken,
                "action": "start",
                "host": "127.0.0.1"
            }}),
        )
        .await
        .expect("start pub_taken");
        let url_taken = started_taken["WorkflowPublicationRuntimeControlled"]["local_url"]
            .as_str()
            .unwrap()
            .to_string();
        let port_taken: u16 = url_taken
            .trim_start_matches("http://127.0.0.1:")
            .trim_end_matches('/')
            .parse()
            .unwrap();
        assert_ne!(port_on, port_taken);

        // Exercise Inspect -> repeat Start -> RegisterWorkflowPublicationEndpoint (changing
        // deployment.kind to "local", as the real server does every 60s) before persisting
        // session state via pub_off, proving desired_state and process_identity survive.
        request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "action": "inspect"
            }}),
        )
        .await
        .expect("inspect running pub_on");
        request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "action": "start",
                "host": "127.0.0.1"
            }}),
        )
        .await
        .expect("repeat start running pub_on");
        let registered = request(
            &mut socket1,
            json!({"RegisterWorkflowPublicationEndpoint": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "local_url": url_on
            }}),
        )
        .await
        .expect("register endpoint on running pub_on");
        let reg_deployment = &registered["WorkflowPublicationEndpointRegistered"]["publication"]["deployment"];
        assert_eq!(reg_deployment["kind"].as_str(), Some("local"));
        assert_eq!(reg_deployment["desired_state"].as_str(), Some("running"));
        assert!(
            reg_deployment["process_identity"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
            "endpoint registration after Inspect/Start must keep process_identity: {reg_deployment}"
        );

        request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_off,
                "action": "start",
                "host": "127.0.0.1"
            }}),
        )
        .await
        .expect("start pub_off");
        request(
            &mut socket1,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_off,
                "action": "stop"
            }}),
        )
        .await
        .expect("stop pub_off");

        assert!(fetch_health_json(port_on).await.is_some());
        assert!(fetch_health_json(port_taken).await.is_some());
        drop(socket1);

        // Clean real shutdown of kernel #1 keeping state on disk.
        kernel1
            .stop_keeping_state(std::time::Duration::from_secs(15))
            .await;

        // Wait until port_taken is free, then hold it to simulate another service taking it while down.
        let port_blocker = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port_taken)) {
                    break listener;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("old pub_taken gateway must exit after kernel shutdown");

        // 2. Start kernel #2 on the same state. Without any clicks:
        //    - pub_on comes back on the exact same port_on and answers /health
        //    - pub_taken comes back on a new free port and updates open_url
        //    - pub_off stays stopped
        let kernel2 = real_kernel::start_binary(&installed_kernel, &scratch, &base_env, None);
        let mut socket2 = connect(&kernel2).await;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let (state_on, state_taken) = loop {
            let on = get_publication_state(&mut socket2, &session_id, &pub_on).await;
            let taken = get_publication_state(&mut socket2, &session_id, &pub_taken).await;
            let on_ready = on["status"].as_str() == Some("running")
                && on["open_url"].as_str() == Some(url_on.as_str())
                && fetch_health_json(port_on).await.is_some();
            let taken_url = taken["open_url"].as_str().unwrap_or_default();
            let taken_port = taken_url
                .strip_prefix("http://127.0.0.1:")
                .and_then(|rest| rest.trim_end_matches('/').parse::<u16>().ok());
            let taken_ready = taken["status"].as_str() == Some("running")
                && taken_port.is_some_and(|port| port != port_taken)
                && match taken_port {
                    Some(port) => fetch_health_json(port).await.is_some(),
                    None => false,
                };
            if on_ready && taken_ready {
                break (on, taken);
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "publications did not recover automatically after restart: pub_on={on} pub_taken={taken}"
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        };
        assert_eq!(state_on["status"].as_str(), Some("running"));
        assert_eq!(state_on["open_url"].as_str(), Some(url_on.as_str()));
        assert_eq!(state_taken["status"].as_str(), Some("running"));
        assert_ne!(state_taken["open_url"].as_str(), Some(url_taken.as_str()));

        let state_off = get_publication_state(&mut socket2, &session_id, &pub_off).await;
        assert_eq!(state_off["status"].as_str(), Some("stopped"));
        assert!(state_off["open_url"].is_null());

        drop(port_blocker);
        drop(socket2);
        kernel2
            .stop_keeping_state(std::time::Duration::from_secs(15))
            .await;

        // 3. Remove the gateway file so recovery cannot start: state must settle to "stopped"
        //    with one plain sentence (never "running" while nothing answers).
        std::fs::remove_file(&gateway_file).unwrap();
        let kernel3 = real_kernel::start_binary(&installed_kernel, &scratch, &base_env, None);
        let mut socket3 = connect(&kernel3).await;
        let fail_deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let failed_on = loop {
            let on = get_publication_state(&mut socket3, &session_id, &pub_on).await;
            assert_ne!(
                on["status"].as_str(),
                Some("running"),
                "publication must never show running when gateway cannot start: {on}"
            );
            if on["status"].as_str() == Some("stopped")
                && on["runtime_last_error"].as_str().is_some_and(|e| !e.is_empty())
            {
                break on;
            }
            if std::time::Instant::now() >= fail_deadline {
                panic!("publication did not settle to stopped with error when gateway missing: {on}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        };
        assert!(failed_on["open_url"].is_null());
        let err_text = failed_on["runtime_last_error"].as_str().unwrap();
        assert_eq!(
            err_text,
            "This machine's Chariox is incomplete. Update it.",
            "failed start error must be one plain sentence without internal prefixes or paths"
        );
        drop(socket3);
        kernel3
            .stop_keeping_state(std::time::Duration::from_secs(15))
            .await;

        // 4. Surviving gateway on port_on: restore gateway file, start kernel #4 with
        //    CHARIOX_TEST_SURVIVE_KERNEL_EXIT=1 and the PID of another process in the HTTP status
        //    response, stop kernel #4 while the gateway stays alive, then start kernel #5 and
        //    verify kernel #5 adopts the surviving gateway by its kernel-persisted identity
        //    (not by the HTTP process_id), stops the surviving gateway on Stop,
        //    and leaves the foreign process alive.
        std::fs::write(&gateway_file, STUB_GATEWAY).unwrap();
        let mut foreign_child = std::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn unrelated foreign process");
        let foreign_pid = foreign_child.id();
        let mut survive_env = base_env.clone();
        survive_env.push((
            "CHARIOX_TEST_SURVIVE_KERNEL_EXIT",
            std::ffi::OsString::from("1"),
        ));
        survive_env.push((
            "CHARIOX_TEST_SPOOF_HTTP_PID",
            std::ffi::OsString::from(foreign_pid.to_string()),
        ));
        let kernel4 = real_kernel::start_binary(&installed_kernel, &scratch, &survive_env, None);
        let mut socket4 = connect(&kernel4).await;
        let survive_deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let on = get_publication_state(&mut socket4, &session_id, &pub_on).await;
            if on["status"].as_str() == Some("running")
                && on["open_url"].as_str() == Some(url_on.as_str())
            {
                break;
            }
            if std::time::Instant::now() >= survive_deadline {
                let _ = foreign_child.kill();
                let _ = foreign_child.wait();
                panic!("kernel #4 did not recover pub_on before survival test: {on}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        let survivor_pid = fetch_health_json(port_on)
            .await
            .and_then(|health| health["pid"].as_u64())
            .and_then(|pid| u32::try_from(pid).ok())
            .expect("surviving gateway PID from /health");
        // Inspect -> repeat Start -> RegisterWorkflowPublicationEndpoint before stopping
        // pub_taken (which persists session state) so survival adoption is tested with the
        // exact post-refresh deployment metadata (kind="local", preserved process_identity).
        request(
            &mut socket4,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "action": "inspect"
            }}),
        )
        .await
        .expect("inspect surviving pub_on");
        repeat_start_after_recovery(&mut socket4, &session_id, &pub_on, survive_deadline)
            .await
            .expect("repeat start surviving pub_on");
        let reg4 = request(
            &mut socket4,
            json!({"RegisterWorkflowPublicationEndpoint": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "local_url": url_on
            }}),
        )
        .await
        .expect("register endpoint on surviving pub_on");
        assert_eq!(
            reg4["WorkflowPublicationEndpointRegistered"]["publication"]["deployment"]["kind"]
                .as_str(),
            Some("local")
        );
        assert_eq!(
            reg4["WorkflowPublicationEndpointRegistered"]["publication"]["deployment"]["desired_state"]
                .as_str(),
            Some("running")
        );
        // Stop pub_taken before stopping kernel #4 so only pub_on stays alive as the survivor.
        let _ = request(
            &mut socket4,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_taken,
                "action": "stop"
            }}),
        )
        .await;
        drop(socket4);
        kernel4
            .stop_keeping_state(std::time::Duration::from_secs(15))
            .await;
        let post_stop_health = fetch_health_json(port_on)
            .await
            .expect("surviving gateway stays alive after kernel #4 exits");
        assert_eq!(
            post_stop_health["pid"].as_u64(),
            Some(u64::from(survivor_pid))
        );

        let kernel5 = real_kernel::start_binary(&installed_kernel, &scratch, &base_env, None);
        let mut socket5 = connect(&kernel5).await;
        let adopt_deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let on = get_publication_state(&mut socket5, &session_id, &pub_on).await;
            if on["status"].as_str() == Some("running")
                && on["open_url"].as_str() == Some(url_on.as_str())
            {
                break;
            }
            if std::time::Instant::now() >= adopt_deadline {
                let _ = foreign_child.kill();
                let _ = foreign_child.wait();
                panic!("kernel #5 did not adopt surviving gateway on port_on: {on}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        let health = fetch_health_json(port_on)
            .await
            .expect("adopted gateway answers /health");
        assert_eq!(
            health["pid"].as_u64(),
            Some(u64::from(survivor_pid)),
            "kernel must adopt the surviving gateway without starting a second one"
        );
        // Explicitly stopping the publication must stop the adopted surviving gateway
        // and leave the unrelated foreign process whose PID appeared in HTTP status alive.
        request(
            &mut socket5,
            json!({"ControlWorkflowPublicationRuntime": {
                "session_id": session_id,
                "publication_ref": pub_on,
                "action": "stop"
            }}),
        )
        .await
        .expect("stop adopted publication");
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if fetch_health_json(port_on).await.is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("stopping adopted publication must stop the surviving gateway process");
        assert!(
            foreign_child.try_wait().unwrap().is_none(),
            "stopping adopted publication must ignore HTTP process_id and leave foreign process alive"
        );
        let _ = foreign_child.kill();
        let _ = foreign_child.wait();
        drop(socket5);
        drop(kernel5);
    });
}
