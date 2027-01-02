// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Re-exports the standalone Claude Code native hook implementation from `chariox-claude-hook`
//! so `chariox-kernel --claude-native-hook` remains a zero-duplication fallback while the
//! standalone `chariox-claude-hook` binary eliminates multi-hundred-MB ELF startup overhead.

#[cfg(any(test, feature = "test-support"))]
pub use chariox_claude_hook::run_claude_native_hook_for_test_subprocess;
#[cfg(test)]
use chariox_claude_hook::*;
pub use chariox_claude_hook::{
    permission_hook_wait_duration, run_claude_native_hook_from_process, CLAUDE_NATIVE_HOOK_ARG,
    CLAUDE_NATIVE_HOOK_BINARY_NAME, CLAUDE_NATIVE_HOOK_STANDALONE_NAME,
};
#[cfg(test)]
pub(crate) use chariox_claude_hook::{
    TEST_PERMISSION_WAIT_MS_ENV, TEST_STDOUT_FILE_ENV, TEST_WATCHDOG_MS_ENV,
};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::env;
    use std::fs;
    use std::io::Write;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore]
    fn claude_native_hook_test_subprocess() {
        run_claude_native_hook_for_test_subprocess();
    }

    pub(crate) fn test_hook_command(stdout_file: &Path) -> std::process::Command {
        let mut cmd = crate::process_spawn::command(
            env::current_exe().expect("test executable path should resolve"),
        );
        cmd.args([
            "--exact",
            "provider::claude::native_hook::tests::claude_native_hook_test_subprocess",
            "--ignored",
            "--nocapture",
        ])
        .env(TEST_STDOUT_FILE_ENV, stdout_file);
        cmd
    }

    #[test]
    fn utf8_chunks_never_split_two_byte_or_four_byte_scalars() {
        // Place 'ñ' (2 bytes: 0xC3 0xB1) straddling the 6000-byte boundary.
        let with_ntilde = format!("{}ñTAIL", "a".repeat(CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 1));
        let chunks = utf8_context_chunks(&with_ntilde, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 1);
        assert_eq!(chunks[1], "ñTAIL");
        assert_eq!(chunks.concat(), with_ntilde);

        // Place '🦀' (4 bytes) straddling the 6000-byte boundary.
        let with_emoji = format!("{}🦀END", "b".repeat(CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 2));
        let chunks = utf8_context_chunks(&with_emoji, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 2);
        assert_eq!(chunks[1], "🦀END");
        assert_eq!(chunks.concat(), with_emoji);
    }

    #[test]
    fn empty_stdin_1mb_input_unwritable_events_watchdog_and_two_sessions_at_once() {
        use std::process::Stdio;

        let dir = crate::test_support::TestTempDir::new("claude-native-hook-edges");
        let events = dir.path().join("events.jsonl");
        let context = dir.path().join("hidden-context.txt");
        let ctx_resp = dir.path().join("ctx-resp");
        let perm_resp = dir.path().join("perm-resp");
        fs::create_dir_all(&ctx_resp).unwrap();
        fs::create_dir_all(&perm_resp).unwrap();
        fs::write(&events, "").unwrap();
        fs::write(&context, "SHORT-CTX").unwrap();

        // 1. No input at all (0-byte EOF): records hook_event_name="unknown" and exits 0.
        let out_file = dir.path().join("out-empty.json");
        let mut child = test_hook_command(&out_file);
        let mut spawned = child
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &ctx_resp)
            .env("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES", &perm_resp)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(spawned.stdin.take());
        let output = spawned.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let recorded = fs::read_to_string(&events).unwrap();
        assert!(
            recorded.contains("\"hook_event_name\":\"unknown\""),
            "{recorded}"
        );

        // 2. Input > 1 MB (1.2 MB prompt JSON) across all 8 concurrent UserPromptSubmit hooks.
        fs::write(&events, "").unwrap();
        let big_prompt = "x".repeat(1_200_000);
        let big_payload = serde_json::to_vec(&json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "sess-1mb",
            "prompt": big_prompt,
        }))
        .unwrap();
        let mut children = Vec::new();
        for idx in 0..8usize {
            let of = dir.path().join(format!("out-1mb-{idx}.json"));
            let mut cmd = test_hook_command(&of);
            let mut c = cmd
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &ctx_resp)
                .env("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES", &perm_resp)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", idx.to_string())
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let payload_clone = big_payload.clone();
            let mut stdin = c.stdin.take().unwrap();
            let writer = thread::spawn(move || {
                let _ = stdin.write_all(&payload_clone);
            });
            children.push((idx, of, c, writer));
        }
        let mut joined = String::new();
        for (idx, of, c, writer) in children {
            let out = c.wait_with_output().unwrap();
            writer.join().unwrap();
            assert!(
                out.status.success(),
                "1MB hook {idx} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let stdout_bytes = fs::read(&of).unwrap_or_default();
            let v: Value = serde_json::from_slice(&stdout_bytes).unwrap();
            joined.push_str(
                v["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap(),
            );
        }
        assert_eq!(joined, "SHORT-CTX");

        // 3. Unwritable events file (read-only dir + unwritable file path): exits non-zero cleanly without hanging.
        let ro_events = dir.path().join("nonexistent-dir/events.jsonl");
        let out_ro = dir.path().join("out-ro.json");
        let mut cmd = test_hook_command(&out_ro);
        let mut c = cmd
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &ro_events)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", "0")
            .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(br#"{"hook_event_name":"UserPromptSubmit","prompt":"hi"}"#)
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!out.stderr.is_empty());

        // 4. Watchdog expiration: writes .watchdog + CharioxContextFailed and exits 2 when chunk env is set.
        fs::write(&events, "").unwrap();
        let out_wd = dir.path().join("out-wd.json");
        let mut cmd = test_hook_command(&out_wd);
        let mut c = cmd
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &ctx_resp)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", "0")
            .env(TEST_WATCHDOG_MS_ENV, "250")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(
                br#"{"hook_event_name":"UserPromptSubmit","session_id":"wd-1","prompt":"hi"}"#,
            )
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        let wd_log = fs::read_to_string(format!("{}.watchdog", events.display())).unwrap();
        assert!(wd_log.contains("hook_event_not_resolved"), "{wd_log}");
        let ev_log = fs::read_to_string(&events).unwrap();
        assert!(ev_log.contains("CharioxContextFailed"), "{ev_log}");

        // 5. Two sessions at once: 16 concurrent hooks across 2 session roots complete with isolated contexts.
        let s1 = dir.path().join("sess1");
        let s2 = dir.path().join("sess2");
        for (s, ctx) in [(&s1, "SESSION-ONE-CTX"), (&s2, "SESSION-TWO-CTX")] {
            fs::create_dir_all(s.join("ctx-resp")).unwrap();
            fs::create_dir_all(s.join("perm-resp")).unwrap();
            fs::write(s.join("events.jsonl"), "").unwrap();
            fs::write(s.join("hidden-context.txt"), ctx).unwrap();
        }
        let mut all = Vec::new();
        for (tag, s) in [("s1", &s1), ("s2", &s2)] {
            for idx in 0..8usize {
                let of = s.join(format!("out-{idx}.json"));
                let mut cmd = test_hook_command(&of);
                let mut c = cmd
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", s.join("events.jsonl"))
                    .env(
                        "CHARIOX_CLAUDE_NATIVE_CONTEXT",
                        s.join("hidden-context.txt"),
                    )
                    .env(
                        "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                        s.join("ctx-resp"),
                    )
                    .env(
                        "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                        s.join("perm-resp"),
                    )
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", idx.to_string())
                    .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                c.stdin
                    .take()
                    .unwrap()
                    .write_all(
                        serde_json::to_string(&json!({
                            "hook_event_name": "UserPromptSubmit",
                            "session_id": tag,
                            "prompt": "same prompt in both sessions",
                        }))
                        .unwrap()
                        .as_bytes(),
                    )
                    .unwrap();
                all.push((tag, idx, of, c));
            }
        }
        let mut out_s1 = String::new();
        let mut out_s2 = String::new();
        for (tag, idx, of, c) in all {
            let out = c.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "{tag} hook {idx} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let v: Value = serde_json::from_slice(&fs::read(&of).unwrap()).unwrap();
            let text = v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap();
            if tag == "s1" {
                out_s1.push_str(text);
            } else {
                out_s2.push_str(text);
            }
        }
        assert_eq!(out_s1, "SESSION-ONE-CTX");
        assert_eq!(out_s2, "SESSION-TWO-CTX");
    }

    #[test]
    fn concurrent_permission_hooks_append_separate_jsonl_records_and_receive_decisions() {
        use std::collections::{HashMap, HashSet};
        use std::process::Stdio;
        use std::sync::{Arc, Barrier};

        const PARALLEL_HOOKS: usize = 16;
        let dir = crate::test_support::TestTempDir::new("claude-native-hook-parallel-perm");
        let events = dir.path().join("events.jsonl");
        let perm_resp = dir.path().join("perm-resp");
        fs::create_dir_all(&perm_resp).unwrap();
        fs::write(&events, "").unwrap();

        // Spawn 16 parallel PermissionRequest hook processes hitting the same events.jsonl.
        let barrier = Arc::new(Barrier::new(PARALLEL_HOOKS));
        let mut workers = Vec::with_capacity(PARALLEL_HOOKS);
        for idx in 0..PARALLEL_HOOKS {
            let barrier = Arc::clone(&barrier);
            let events = events.clone();
            let perm_resp = perm_resp.clone();
            let out_file = dir.path().join(format!("out-perm-{idx}.json"));
            workers.push(thread::spawn(move || {
                let payload = serde_json::to_vec(&json!({
                    "hook_event_name": "PermissionRequest",
                    "session_id": "parallel-perm-session",
                    "permission_mode": "default",
                    "tool_name": format!("Bash_{idx}"),
                    "tool_input": {
                        "command": format!("echo parallel-{idx}-{}", "p".repeat(180))
                    }
                }))
                .unwrap();
                let mut cmd = test_hook_command(&out_file);
                let mut child = cmd
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
                    .env("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES", &perm_resp)
                    .env(TEST_PERMISSION_WAIT_MS_ENV, "15000")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                // Release stdin payloads simultaneously so hooks race on events.jsonl appends.
                barrier.wait();
                child.stdin.take().unwrap().write_all(&payload).unwrap();
                let output = child.wait_with_output().unwrap();
                (idx, out_file, output)
            }));
        }

        // Kernel-side watcher: parse every complete line as standalone JSON and deliver decisions.
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut answered: HashSet<String> = HashSet::new();
        let mut seen_tools: HashMap<String, String> = HashMap::new();
        while answered.len() < PARALLEL_HOOKS && Instant::now() < deadline {
            let content = fs::read_to_string(&events).unwrap_or_default();
            for line in content.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let parsed: Value = serde_json::from_str(line).unwrap_or_else(|err| {
                    panic!("events.jsonl line corrupted/interleaved ({err}): {line}")
                });
                if parsed["hook_event_name"].as_str() != Some("PermissionRequest") {
                    continue;
                }
                let req_id = parsed["hook_context_request_id"]
                    .as_str()
                    .expect("PermissionRequest record must include hook_context_request_id")
                    .to_string();
                if answered.insert(req_id.clone()) {
                    let tool_name = parsed["tool_name"].as_str().unwrap().to_string();
                    let idx: usize = tool_name.strip_prefix("Bash_").unwrap().parse().unwrap();
                    let decision = if idx.is_multiple_of(2) {
                        json!({
                            "behavior": "allow",
                            "message": format!("allowed-{idx}")
                        })
                    } else {
                        json!({
                            "behavior": "deny",
                            "message": format!("denied-{idx}")
                        })
                    };
                    seen_tools.insert(tool_name, req_id.clone());
                    let resp_path = perm_resp.join(format!("{req_id}.json"));
                    let tmp_path = perm_resp.join(format!("{req_id}.json.tmp"));
                    fs::write(&tmp_path, serde_json::to_vec(&decision).unwrap()).unwrap();
                    fs::rename(&tmp_path, &resp_path).unwrap();
                }
            }
            if answered.len() < PARALLEL_HOOKS {
                thread::sleep(Duration::from_millis(10));
            }
        }

        assert_eq!(
            answered.len(),
            PARALLEL_HOOKS,
            "all {PARALLEL_HOOKS} parallel PermissionRequest events must be cleanly parsed"
        );
        assert_eq!(seen_tools.len(), PARALLEL_HOOKS);

        for worker in workers {
            let (idx, out_file, output) = worker.join().unwrap();
            assert!(
                output.status.success(),
                "parallel hook {idx} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let response: Value = serde_json::from_slice(&fs::read(&out_file).unwrap()).unwrap();
            let decision = &response["hookSpecificOutput"]["decision"];
            if idx.is_multiple_of(2) {
                assert_eq!(decision["behavior"].as_str(), Some("allow"));
            } else {
                assert_eq!(decision["behavior"].as_str(), Some("deny"));
                assert_eq!(
                    decision["message"].as_str(),
                    Some(format!("denied-{idx}").as_str())
                );
            }
        }

        // Final full-file check: every line is standalone valid JSON.
        let final_content = fs::read_to_string(&events).unwrap();
        let non_empty_lines: Vec<&str> = final_content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert_eq!(non_empty_lines.len(), PARALLEL_HOOKS);
        for line in non_empty_lines {
            let _: Value = serde_json::from_str(line)
                .unwrap_or_else(|err| panic!("corrupted final events.jsonl line ({err}): {line}"));
        }
    }

    #[test]
    fn user_prompt_submit_forwards_origin_fields_and_classifies_explicit_origins() {
        use std::process::Stdio;

        let dir = crate::test_support::TestTempDir::new("chariox-claude-hook-origins");
        let events = dir.path().join("events.jsonl");
        let context_file = dir.path().join("hidden-context.txt");
        let context_resp = dir.path().join("hook-context-responses");
        fs::create_dir_all(&context_resp).unwrap();
        fs::write(&events, "").unwrap();
        fs::write(&context_file, "ctx").unwrap();

        let cases = [
            (
                "explicit-task-origin",
                json!({
                    "hook_event_name": "UserPromptSubmit",
                    "session_id": "sess-origin-1",
                    "prompt": "plain text without tag",
                    "origin": { "kind": "task-notification" },
                    "turn_origin": "task_notification"
                }),
                true,
            ),
            (
                "explicit-person-overrides-tag",
                json!({
                    "hook_event_name": "UserPromptSubmit",
                    "session_id": "sess-origin-2",
                    "prompt": "<task-notification>quoted by human</task-notification>",
                    "origin": { "kind": "human" },
                    "prompt_source": "typed",
                    "turn_origin": "human"
                }),
                false,
            ),
            (
                "camel-case-origin-fields",
                json!({
                    "hook_event_name": "UserPromptSubmit",
                    "session_id": "sess-origin-3",
                    "prompt": "camel case notification",
                    "turnOrigin": "task-notification",
                    "promptSource": "internal"
                }),
                true,
            ),
        ];

        for (idx, (label, payload, expect_notification)) in cases.iter().enumerate() {
            let out_file = dir.path().join(format!("out-origin-{idx}.json"));
            let mut cmd = test_hook_command(&out_file);
            let mut child = cmd
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &events)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &context_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &context_resp)
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(serde_json::to_string(payload).unwrap().as_bytes())
                .unwrap();

            // Wait for the record to appear, then answer its context request so the hook exits fast.
            let deadline = Instant::now() + Duration::from_secs(10);
            let record = loop {
                let text = fs::read_to_string(&events).unwrap_or_default();
                let found = text
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .find(|val| val["session_id"] == payload["session_id"]);
                if let Some(rec) = found {
                    break rec;
                }
                assert!(
                    Instant::now() < deadline,
                    "{label}: hook did not emit event record"
                );
                thread::sleep(Duration::from_millis(10));
            };
            let req_id = record["hook_context_request_id"].as_str().unwrap();
            let resp_path = context_resp.join(format!("{req_id}.txt"));
            fs::write(&resp_path, "ctx").unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{label}: hook failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                record.get("notification_context").and_then(Value::as_bool),
                (*expect_notification).then_some(true),
                "{label}: unexpected notification_context in {record}"
            );
            for field in [
                "origin",
                "prompt_source",
                "promptSource",
                "turn_origin",
                "turnOrigin",
            ] {
                assert_eq!(
                    record.get(field),
                    payload.get(field),
                    "{label}: field {field} mismatch in {record}"
                );
            }
        }
    }
}
