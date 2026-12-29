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
                text.contains("This machine is missing the workflow trigger server."),
                "expected plain missing-server sentence, got: {text}"
            );
            assert!(
                !text.contains("chariox-cli")
                    && !text.contains("CHARIOX_")
                    && !text.contains(&scratch.display().to_string()),
                "error must contain no command, env var, or path: {text}"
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
