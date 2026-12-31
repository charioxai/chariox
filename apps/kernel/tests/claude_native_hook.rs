// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chariox_kernel::provider::{
    claude_hook_binary_bind_paths, prepare_claude_native_tui_files_with_hook_binary,
    LaunchProviderRequest, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES, CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS,
    CLAUDE_NATIVE_HOOK_ARG, CLAUDE_NATIVE_HOOK_BINARY_NAME,
};
use chariox_kernel_base::test_support::TestTempDir;

const KERNEL_BIN: &str = env!("CARGO_BIN_EXE_chariox-kernel");

#[test]
fn real_kernel_binary_runs_all_eight_prompt_hooks_under_empty_path_without_node() {
    let request = LaunchProviderRequest::new(
        "session-real-bin",
        "claude",
        "claude-headless",
        "default",
        "sonnet",
    );
    let files =
        prepare_claude_native_tui_files_with_hook_binary(&request, Path::new(KERNEL_BIN)).unwrap();
    let settings: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&files.settings_file).unwrap()).unwrap();

    // Multi-chunk context placing both 2-byte 'ñ' and 4-byte '🦀' across 6,000-byte cuts.
    let context = format!(
        "{}ñ{}🦀TAIL",
        "a".repeat(CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 1),
        "b".repeat(CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 4),
    );
    fs::write(&files.context_file, &context).unwrap();

    let hook_entries = settings["hooks"]["UserPromptSubmit"][0]["hooks"]
        .as_array()
        .unwrap();
    assert_eq!(hook_entries.len(), CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS);

    let (tx, rx) = std::sync::mpsc::channel();
    for (idx, entry) in hook_entries.iter().enumerate() {
        let cmd = entry["command"].as_str().unwrap().to_string();
        assert!(cmd.contains(CLAUDE_NATIVE_HOOK_BINARY_NAME));
        assert!(cmd.contains(CLAUDE_NATIVE_HOOK_ARG));
        assert!(!cmd.contains("node") && !cmd.contains(".mjs"));
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut child = Command::new("/bin/sh")
                .args(["-c", &cmd])
                .env("PATH", "/nonexistent")
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook shell should spawn");
            child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    br#"{"hook_event_name":"UserPromptSubmit","session_id":"real-s1","prompt":"hello"}"#,
                )
                .unwrap();
            let output = child.wait_with_output().unwrap();
            let _ = tx.send((idx, output));
        });
    }
    drop(tx);

    let mut chunks = Vec::new();
    for (idx, output) in rx {
        assert!(
            output.status.success(),
            "real kernel hook {idx} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let response: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("stdout must be clean JSON");
        let chunk = response["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(chunk.len() <= CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES);
        chunks.push(chunk.to_string());
    }
    assert_eq!(chunks.concat(), context);

    let events = fs::read_to_string(&files.events_file).unwrap();
    let records: Vec<serde_json::Value> = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        records
            .iter()
            .filter(|r| r["hook_event_name"] == "UserPromptSubmit")
            .count(),
        1
    );
    let receipt = records
        .iter()
        .find(|r| r["hook_event_name"] == "CharioxContextDelivered")
        .expect("CharioxContextDelivered receipt must be recorded");
    assert!(
        receipt["at_ms"].as_u64().is_some_and(|ms| ms > 0),
        "CharioxContextDelivered must preserve at_ms"
    );
}

#[test]
fn real_kernel_binary_enforces_seven_second_watchdog_on_stalled_prompt_hook() {
    let dir = TestTempDir::new("claude-real-watchdog");
    let events = dir.path().join("events.jsonl");
    let context = dir.path().join("hidden-context.txt");
    let ctx_resp = dir.path().join("ctx-resp");
    fs::create_dir_all(&ctx_resp).unwrap();
    fs::write(&events, "").unwrap();
    fs::write(&context, "").unwrap();

    let started = Instant::now();
    let mut child = Command::new(KERNEL_BIN)
        .arg(CLAUDE_NATIVE_HOOK_ARG)
        .env("PATH", "/nonexistent")
        .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &ctx_resp)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Write a prompt event and close stdin; no peers connect and no response arrives,
    // so coordination hits the 6 s socket deadline or 7 s watchdog cleanly.
    // To force the 7 s watchdog specifically, pass a peer hook waiting on a live
    // socket that never answers.
    let mut peer = Command::new(KERNEL_BIN)
        .arg(CLAUDE_NATIVE_HOOK_ARG)
        .env("PATH", "/nonexistent")
        .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &ctx_resp)
        .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let payload = br#"{"hook_event_name":"UserPromptSubmit","session_id":"wd-real","prompt":"hi"}"#;
    child.stdin.take().unwrap().write_all(payload).unwrap();
    peer.stdin.take().unwrap().write_all(payload).unwrap();

    let out_primary = child.wait_with_output().unwrap();
    let out_peer = peer.wait_with_output().unwrap();
    let elapsed = started.elapsed();

    assert_eq!(out_primary.status.code(), Some(2));
    assert_eq!(out_peer.status.code(), Some(2));
    assert!(
        elapsed >= Duration::from_secs(4) && elapsed < Duration::from_secs(12),
        "stalled hook must exit boundedly, took {elapsed:?}"
    );
    let ev_log = fs::read_to_string(&events).unwrap();
    assert!(ev_log.contains("CharioxContextFailed"), "{ev_log}");
}

#[cfg(target_os = "linux")]
#[test]
fn real_kernel_binary_hook_runs_inside_bwrap_confinement() {
    let bwrap = Path::new("/usr/bin/bwrap");
    if !bwrap.is_file() {
        return;
    }
    let probe = Command::new(bwrap)
        .args(["--unshare-user", "--ro-bind", "/", "/", "--", "/bin/true"])
        .output();
    let Ok(probe_out) = probe else { return };
    if !probe_out.status.success() {
        return;
    }

    let request = LaunchProviderRequest::new(
        "session-bwrap-hook",
        "claude",
        "claude-headless",
        "default",
        "sonnet",
    );
    let files =
        prepare_claude_native_tui_files_with_hook_binary(&request, Path::new(KERNEL_BIN)).unwrap();
    let root = files.settings_file.parent().unwrap();
    let settings: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&files.settings_file).unwrap()).unwrap();
    let session_start_cmd = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();

    // Run inside a minimal bwrap mount namespace (mirroring visitor_place + managed_isolation)
    // with /tmp masked by tmpfs, only system libs + runtime root mounted, and PATH=/nonexistent.
    let mut cmd = Command::new(bwrap);
    cmd.args([
        "--unshare-user",
        "--unshare-pid",
        "--cap-drop",
        "ALL",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]);
    for sys in ["/usr", "/bin", "/lib", "/lib64"] {
        let p = Path::new(sys);
        if let Ok(target) = fs::read_link(p) {
            cmd.args(["--symlink", &target.display().to_string(), sys]);
        } else if p.is_dir() {
            cmd.args(["--ro-bind", sys, sys]);
        }
    }
    cmd.args([
        "--bind",
        &root.display().to_string(),
        &root.display().to_string(),
    ]);
    // Pin chariox-hook read-only (as visitor_place does).
    let hook_bin = root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
    if !fs::symlink_metadata(&hook_bin)
        .unwrap()
        .file_type()
        .is_symlink()
    {
        cmd.args([
            "--ro-bind",
            &hook_bin.display().to_string(),
            &hook_bin.display().to_string(),
        ]);
    } else {
        for (real, target) in claude_hook_binary_bind_paths(root) {
            cmd.args([
                "--ro-bind",
                &real.display().to_string(),
                &target.display().to_string(),
            ]);
        }
    }
    cmd.args([
        "--setenv",
        "PATH",
        "/nonexistent",
        "--",
        "/bin/sh",
        "-c",
        session_start_cmd,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("bwrap should spawn");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"hook_event_name":"SessionStart","session_id":"confined-1"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "hook must run inside bwrap confinement: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = fs::read_to_string(&files.events_file).unwrap();
    assert!(events.contains("\"confined-1\""), "{events}");
}
