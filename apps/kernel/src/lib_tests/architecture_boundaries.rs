// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::path::{Path, PathBuf};

#[test]
fn transport_output_pump_is_ready_run_driven() {
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("state/src/runtime/state/transport_runtime_state.rs"),
    )
    .expect("transport runtime source should be readable");
    let pump = source
        .split("pub async fn pump_transport_runtime")
        .nth(1)
        .and_then(|tail| {
            tail.split("pub async fn record_terminal_attachment_heartbeat")
                .next()
        })
        .expect("transport output pump should remain discoverable");
    for forbidden in [
        "pump_active_prompt_outputs",
        "list_sessions",
        "list_non_ended_sessions_including_hidden",
    ] {
        assert!(
            !pump.contains(forbidden),
            "transport output pump must consume ready-run identities, not `{forbidden}`"
        );
    }
    let output = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("state/src/runtime/state/provider_output_pump_runtime.rs"),
    )
    .expect("independent provider output source should be readable");
    // MP-08 / MP-10 / MP-11: maintenance must not compete for readiness.
    assert!(!pump.contains("take_ready_provider_run_ids"));
    assert!(!pump.contains("take_due_provider_run_ids"));
    assert!(output.contains("take_ready_provider_run_ids"));
    assert!(output.contains("take_due_provider_run_ids"));
    for forbidden in [
        "pump_active_prompt_outputs",
        "list_sessions",
        "list_non_ended_sessions_including_hidden",
    ] {
        assert!(
            !output.contains(forbidden),
            "output pump must consume ready-run identities, not `{forbidden}`"
        );
    }
}

#[test]
fn provider_run_actors_use_async_mailboxes_and_bounded_blocking_work() {
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("base/src/provider/run_actor/worker.rs"),
    )
    .expect("provider run actor worker source should be readable");
    for forbidden in ["thread::spawn", "mpsc::sync_channel"] {
        assert!(
            !source.contains(forbidden),
            "provider run actors must not allocate a native worker thread per run via `{forbidden}`"
        );
    }
    assert!(source.contains("tokio_mpsc::channel"));
    assert!(source.contains("spawn_blocking"));
    assert!(source.contains("blocking_executor_permits"));
}

/// The kernel binary runs without `RUST_MIN_STACK`; a thread that syncs remote extension
/// manifests must not fall back to the 2 MiB default stack.
#[test]
fn remote_extension_manifest_sync_threads_use_the_kernel_runtime_stack() {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("state/src/runtime/state");
    for (relative, thread) in [
        (
            "room_browser_manifest_sync.rs",
            "room-browser-manifest-sync",
        ),
        (
            "agent_config_runtime_state.rs",
            "remote-extension-manifest-retry",
        ),
    ] {
        let source = std::fs::read_to_string(src_root.join(relative))
            .expect("manifest sync source should be readable");
        let builder = source
            .split("std::thread::Builder::new()")
            .find(|part| part.contains(thread))
            .unwrap_or_else(|| panic!("{relative} must start `{thread}` with a thread builder"));
        let builder = &builder[..builder.find(".spawn(").expect("builder spawns")];
        assert!(
            builder.contains("KERNEL_RUNTIME_THREAD_STACK_SIZE"),
            "{relative}: `{thread}` must set the kernel runtime thread stack"
        );
    }
}

#[test]
fn remote_provider_launches_preserve_explicit_adapter_selection() {
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for relative in [
        "state/src/runtime/state/provider_launch_runtime.rs",
        "base/src/local/provider_requests.rs",
    ] {
        let source = std::fs::read_to_string(manifest_root.join(relative))
            .expect("remote provider launch source should be readable");
        assert!(
            source.contains("adapter_key_for_provider(&request.adapter_key)"),
            "{relative} must forward the requested adapter independently from provider identity"
        );
        assert!(
            !source.contains("adapter_key_for_provider(&request.provider)"),
            "{relative} must not replace an explicit remote adapter with provider identity"
        );
    }
    let peer_dispatch =
        std::fs::read_to_string(manifest_root.join("src/transport/relay_client/peer_requests.rs"))
            .expect("relay peer dispatch source should be readable");
    assert!(peer_dispatch.contains("adapter_key,"));
    assert!(!peer_dispatch.contains("adapter_key: _,"));
    assert!(!peer_dispatch.contains("adapter_key_for_provider(&provider)"));
}

#[test]
fn runtime_command_paths_do_not_lock_daemon_app() {
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_root = manifest_root.join("src");
    let state_src_root = manifest_root.join("state/src");
    let mut paths: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (base_root, dir) in [
        (&src_root, src_root.join("runtime")),
        (&state_src_root, state_src_root.join("runtime")),
        (&src_root, src_root.join("runtime_transport")),
        (&src_root, src_root.join("transport/relay_client")),
    ] {
        for path in rust_files(&dir) {
            let relative = path
                .strip_prefix(base_root)
                .expect("kernel source should live under src")
                .to_path_buf();
            paths.push((path, relative));
        }
    }
    for path in [
        src_root.join("runtime_transport.rs"),
        src_root.join("transport/relay_client.rs"),
    ] {
        if path.exists() {
            let relative = path
                .strip_prefix(&src_root)
                .expect("kernel source should live under src")
                .to_path_buf();
            paths.push((path, relative));
        }
    }
    paths.sort();
    paths.dedup();

    let mut violations = Vec::new();
    for (path, relative) in paths {
        if !scan_runtime_command_path(&relative) {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("runtime source should be readable");
        let production_source = strip_cfg_test_items(&source);
        for pattern in [
            "app.lock().await",
            "app.lock().await;",
            "lock_app_instrumented(",
        ] {
            for (line_index, line) in production_source.lines().enumerate() {
                if line.contains(pattern) {
                    if allowed_direct_app_lock(&relative, line) {
                        continue;
                    }
                    violations.push(format!(
                        "{}:{}: {}",
                        relative.display(),
                        line_index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }

    violations.sort();
    violations.dedup();
    assert!(
        violations.is_empty(),
        "runtime command paths must route app mutations through KernelRuntimeState/owned stores, not direct app.lock().await:\n{}",
        violations.join("\n")
    );
}

fn scan_runtime_command_path(relative: &Path) -> bool {
    // These files are compiled only by cfg(test) modules.
    if relative.starts_with("runtime/state/kernel_access/test_support")
        || matches!(
            relative.to_str(),
            Some(
                "runtime/state/remote_prompt_dispatch_runtime/successor_acknowledgement.rs"
                    | "runtime/state/remote_prompt_dispatch_runtime/rejection_settlement_tests.rs"
            )
        )
    {
        return false;
    }
    if relative.components().any(|component| {
        let Some(component) = component.as_os_str().to_str() else {
            return false;
        };
        component == "tests" || component.ends_with("_tests")
    }) {
        return false;
    }
    if relative
        .file_name()
        .and_then(|file_name| file_name.to_str())
        .is_some_and(|file_name| file_name == "tests.rs" || file_name.ends_with("_tests.rs"))
    {
        return false;
    }
    if relative == Path::new("runtime/router/composition.rs") {
        return false;
    }
    relative
        .extension()
        .and_then(|extension| extension.to_str())
        == Some("rs")
}

fn allowed_direct_app_lock(relative: &Path, line: &str) -> bool {
    relative == Path::new("runtime/state/mod.rs")
        && line
            .trim()
            .contains("lock_app_instrumented(&self.app, \"kernel_runtime_state\")")
        || relative == Path::new("runtime/app_lock.rs")
        || matches!(
            relative.to_str(),
            Some(
                "runtime/external_provider_session_control.rs"
                    | "runtime/router/meta_runtime_command.rs"
                    | "runtime/room_list_control.rs"
            )
        )
}

fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_rust_files(root, &mut files);
    files.sort();
    files
}

fn collect_rust_files(path: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, files);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            files.push(path);
        }
    }
}

fn strip_cfg_test_items(source: &str) -> String {
    const TEST_CFGS: &[&str] = &[
        "#[cfg(test)]",
        "#[cfg(any(test, feature = \"test-support\"))]",
        "#[cfg(all(test, feature = \"test-group-state\"))]",
        "#[cfg(all(test, feature = \"test-group-runtime\"))]",
        "#[cfg(all(test, feature = \"test-group-surface\"))]",
    ];
    let mut stripped = String::with_capacity(source.len());
    let mut cursor = 0;
    while let Some((attribute_offset, marker_len)) = TEST_CFGS
        .iter()
        .filter_map(|marker| {
            source[cursor..]
                .find(marker)
                .map(|offset| (offset, marker.len()))
        })
        .min_by_key(|(offset, _)| *offset)
    {
        let attribute_start = cursor + attribute_offset;
        let after_attribute = attribute_start + marker_len;
        let item_start = skip_attributes_and_whitespace(source, after_attribute);
        let Some(item_end) = cfg_item_end(source, item_start) else {
            break;
        };
        stripped.push_str(&source[cursor..attribute_start]);
        for _ in 0..source[attribute_start..=item_end]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
        {
            stripped.push('\n');
        }
        cursor = item_end + 1;
    }
    stripped.push_str(&source[cursor..]);
    stripped
}

fn skip_attributes_and_whitespace(source: &str, mut cursor: usize) -> usize {
    loop {
        cursor += source[cursor..]
            .bytes()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
        if source[cursor..].starts_with("#[") {
            let Some(close_attribute) = source[cursor..].find(']') else {
                return cursor;
            };
            cursor += close_attribute + 1;
            continue;
        }
        return cursor;
    }
}

fn cfg_item_end(source: &str, item_start: usize) -> Option<usize> {
    let next_brace = source[item_start..]
        .find('{')
        .map(|offset| item_start + offset);
    let next_semicolon = source[item_start..]
        .find(';')
        .map(|offset| item_start + offset);
    match (next_brace, next_semicolon) {
        (Some(open_brace), Some(semicolon)) if semicolon < open_brace => Some(semicolon),
        (Some(open_brace), _) => matching_brace(source, open_brace),
        (None, Some(semicolon)) => Some(semicolon),
        (None, None) => None,
    }
}

fn matching_brace(source: &str, open_brace: usize) -> Option<usize> {
    // Brace matching must ignore braces that live inside string, byte-string,
    // raw-string, or char literals and inside comments; test fixtures embed
    // deliberately unbalanced braces (e.g. malformed JSON response bodies), and
    // a naive byte counter would stop stripping a `#[cfg(test)]` item early.
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = open_brace;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut nesting = 1usize;
                while i < bytes.len() && nesting > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        nesting += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        nesting -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            b'r' | b'b'
                if raw_string_hashes(bytes, i).is_some()
                    && char_before_is_not_identifier(bytes, i) =>
            {
                let hashes = raw_string_hashes(bytes, i).expect("raw string prefix");
                i = skip_raw_string(bytes, i, hashes);
            }
            b'"' => i = skip_quoted(bytes, i, b'"'),
            b'\'' if is_char_literal(bytes, i) => i = skip_quoted(bytes, i, b'\''),
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn char_before_is_not_identifier(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

/// Returns the number of `#` in a raw-string opener starting at `i` (`r"`,
/// `br"`, `r#"`, `br##"`, ...), or `None` if `i` is not a raw-string prefix.
fn raw_string_hashes(bytes: &[u8], i: usize) -> Option<usize> {
    let mut cursor = i;
    if bytes.get(cursor) == Some(&b'b') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    cursor += 1;
    let mut hashes = 0usize;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) == Some(&b'"') {
        Some(hashes)
    } else {
        None
    }
}

fn skip_raw_string(bytes: &[u8], i: usize, hashes: usize) -> usize {
    // Advance past the opening `"`.
    let mut cursor = i;
    while bytes.get(cursor) != Some(&b'"') {
        cursor += 1;
    }
    cursor += 1;
    loop {
        if cursor >= bytes.len() {
            return cursor;
        }
        if bytes[cursor] == b'"' {
            let closes = (1..=hashes).all(|offset| bytes.get(cursor + offset) == Some(&b'#'));
            if closes {
                return cursor + hashes + 1;
            }
        }
        cursor += 1;
    }
}

fn is_char_literal(bytes: &[u8], i: usize) -> bool {
    // Distinguish a char literal (`'{'`, `'\n'`, `'\u{7f}'`) from a lifetime
    // tick (`'a`). A char literal escapes with `\` or closes within a couple of
    // bytes; a lifetime is followed by an identifier and no closing quote.
    match bytes.get(i + 1) {
        Some(b'\\') => true,
        Some(_) => bytes.get(i + 2) == Some(&b'\''),
        None => false,
    }
}

fn skip_quoted(bytes: &[u8], open: usize, delimiter: u8) -> usize {
    let mut cursor = open + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => cursor += 2,
            byte if byte == delimiter => return cursor + 1,
            _ => cursor += 1,
        }
    }
    cursor
}
