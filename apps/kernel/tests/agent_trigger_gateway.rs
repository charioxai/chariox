// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A kernel installed in a release layout (no `chariox-cli`, no `pnpm`) starts
//! the ready-built local HTTP gateway directly with `node`, hands it a one-shot
//! host token, and fails clearly when the gateway is missing.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

#[path = "support/real_kernel.rs"]
mod real_kernel;
use real_kernel::{connect, create_session, node_path, request};

const STUB_GATEWAY: &str = include_str!("agent_trigger_gateway/stub_gateway.mjs");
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
    // Hard-link (falling back to copy) so the kernel's `current_exe()` lives inside
    // `<install>/bin/` with NO `chariox-cli` beside it.
    if std::fs::hard_link(&kernel_src, &kernel_dst).is_err() {
        std::fs::copy(&kernel_src, &kernel_dst).unwrap();
    }
    if include_gateway {
        let gateway_dir = install.join("share/chariox/agent-trigger-gateway");
        std::fs::create_dir_all(&gateway_dir).unwrap();
        std::fs::write(gateway_dir.join("agent-trigger-main.mjs"), STUB_GATEWAY).unwrap();
    }
    kernel_dst
}

#[test]
fn a_kernel_that_requires_a_host_token_starts_the_http_trigger_gateway() {
    let scratch = std::env::temp_dir().join(format!("atg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    for directory in ["bin", "codex-home", "record"] {
        std::fs::create_dir_all(scratch.join(directory)).unwrap();
    }
    let installed_kernel = install_kernel_layout(&scratch, true);
    // Put trap `pnpm` and `chariox-cli` on PATH/bin to prove neither is ever invoked.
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
            let spawned = request(
                &mut socket,
                json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                    "provider": "codex", "model": "gpt-6-luna", "effort": "low",
                    "worktree_id": null, "no_subscribe": true}}),
            )
            .await
            .unwrap();
            let agent_id = spawned["AgentSpawned"]["agent"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{spawned}"))
                .to_string();
            // A trigger reaches a running agent: start its turn.
            let attached = request(
                &mut socket,
                json!({"AttachToSession": {"session_id": session_id,
                    "client_id": "trigger-gateway-test", "capability_level": "FullTerminal"}}),
            )
            .await
            .unwrap();
            let attachment_id = attached["SessionAttached"]["attachment"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{attached}"))
                .to_string();
            request(
                &mut socket,
                json!({"SubmitPrompt": {"session_id": session_id, "attachment_id": attachment_id,
                    "target_agent_id": agent_id, "prompt": "write four hundred parts",
                    "attachments": []}}),
            )
            .await
            .unwrap();

            let trigger = request(
                &mut socket,
                json!({"CreateAgentTrigger": {"session_id": session_id, "agent_id": agent_id,
                    "source": {"kind": "http"}, "busy_policy": "queue",
                    "prompt": "Decide what to do"}}),
            )
            .await
            .unwrap_or_else(|error| panic!("the gateway did not start: {error}"));
            let trigger_id = trigger["AgentTriggerCreated"]["trigger"]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("{trigger}"))
                .to_string();
            // Row 2000: the owner is told an address whose key is not the trigger's id.
            let key = trigger["AgentTriggerCreated"]["trigger"]["source"]["ingress_id"]
                .as_str()
                .unwrap_or_else(|| panic!("{trigger}"));
            assert!(key.len() == 43 && !key.contains(&trigger_id), "{trigger}");

            // What the gateway forwards from a POST.
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let invoked = request(
                    &mut socket,
                    json!({"InvokeAgentTrigger": {"session_id": session_id,
                        "trigger_id": trigger_id, "input": {"event": "pushed"}}}),
                )
                .await
                .unwrap();
                match invoked["AgentTriggerInvoked"]["invocation"]["status"].as_str() {
                    Some("accepted") => break,
                    Some("offline") if Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(200)).await
                    }
                    _ => panic!("the agent did not take the trigger: {invoked}"),
                }
            }
        });
    assert!(
        !trap_marker.exists(),
        "kernel must never invoke pnpm or chariox-cli when starting an HTTP trigger gateway"
    );
    let leftovers: Vec<_> = std::fs::read_dir(scratch.join("tmp"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| {
            name.to_string_lossy()
                .starts_with("chariox-agent-trigger-auth")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "no credential file is left behind: {leftovers:?}"
    );
}

#[test]
fn missing_gateway_fails_clearly_without_running_pnpm_or_chariox_cli() {
    let scratch = std::env::temp_dir().join(format!("atg-missing-{}", std::process::id()));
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
                "CHARIOX_AGENT_TRIGGER_GATEWAY_ENTRY",
                scratch.join("missing/agent-trigger-main.mjs").into(),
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
            let spawned = request(
                &mut socket,
                json!({"SpawnAgent": {"session_id": session_id, "alias": "writer",
                    "provider": "codex", "model": "gpt-6-luna", "effort": "low",
                    "worktree_id": null, "no_subscribe": true}}),
            )
            .await
            .unwrap();
            let agent_id = spawned["AgentSpawned"]["agent"]["id"]
                .as_str()
                .unwrap()
                .to_string();
            let refused = request(
                &mut socket,
                json!({"CreateAgentTrigger": {"session_id": session_id, "agent_id": agent_id,
                    "source": {"kind": "http"}, "busy_policy": "queue",
                    "prompt": "Decide what to do"}}),
            )
            .await
            .expect_err("missing gateway must refuse trigger creation");
            let text = refused.to_string();
            assert!(
                text.contains("missing the configured local HTTP trigger server"),
                "expected clear missing-gateway message, got: {text}"
            );
            assert!(
                !text.contains("serve prepare") && !text.contains("chariox-cli"),
                "error must not tell the user to run serve prepare or chariox-cli: {text}"
            );
        });
    assert!(
        !trap_marker.exists(),
        "kernel must never invoke pnpm or chariox-cli when the gateway is missing"
    );
}
