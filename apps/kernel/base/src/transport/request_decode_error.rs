// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Shape diagnostics shared by the direct, relay, and `chariox_kernel_request` transports.

mod shapes;

use serde_json::Value;

/// The prefix of the message for a request that does not parse; the only `invalid_request`
/// text an external grant holder may read.
pub const DECODE_PREFIX: &str = "invalid request";

/// What a refusal says when this kernel does not know the request's name at all; the gateway
/// fan-out reads it as "not applicable here" for a kernel older than the request.
pub const UNKNOWN_REQUEST_TYPE: &str = "unknown request type";

/// Upper bound on every formatted decode refusal so agents never drown in long variant lists.
pub const MAX_DECODE_MESSAGE_CHARS: usize = 590;

pub fn message(prefix: &str, error: &serde_json::Error, request: Option<&Value>) -> String {
    let Some(request) = request else {
        return format!("{prefix}: {}", compact_serde_detail(&error.to_string()));
    };
    let tracked = serde_path_to_error::deserialize::<_, crate::local::LocalDaemonRequest>(request);
    if let Err(tracked) = tracked {
        let serde_detail = tracked.inner().to_string();
        let serde_path = tracked.path().to_string();
        if serde_path == "." || serde_path.is_empty() {
            if let Some(name) = single_variant_name(request) {
                if !shapes::has_top_level_variant(name)
                    && serde_detail.starts_with(&format!("unknown variant `{name}`,"))
                {
                    return format!(
                        "{prefix}: {UNKNOWN_REQUEST_TYPE} `{name}`. This kernel (protocol {}) does not support this request; update the Chariox client or kernel so both match.",
                        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                    );
                }
            }
        }
        let (path, detail) = choose_diagnosis(request, &serde_path, &serde_detail);
        let example = shapes::example_for_request(request)
            .and_then(|value| serde_json::to_string(&value).ok());
        return format_bounded(prefix, &path, &detail, example.as_deref());
    }
    format!("{prefix}: {}", compact_serde_detail(&error.to_string()))
}

/// Refusal wording for `chariox_kernel_request` MCP tool calls: names the exact
/// nested field and shows one valid read-first example of that request (or
/// similar request names when the request variant itself is unknown).
pub fn tool_message(error: &serde_json::Error, request: &Value) -> String {
    if let Some(name) = single_variant_name(request) {
        if !shapes::has_top_level_variant(name) {
            let similar = similar_request_names(name);
            let body = if similar.is_empty() {
                format!(
                    "invalid kernel request (unknown variant `{name}`): use externally tagged JSON, for example {{\"ListSessions\":null}}"
                )
            } else {
                format!(
                    "invalid kernel request (unknown variant `{name}`; requests with a similar name: {}): use externally tagged JSON, for example {{\"ListSessions\":null}}",
                    similar.join(", ")
                )
            };
            return clamp_chars(body, MAX_DECODE_MESSAGE_CHARS);
        }
        return message("invalid kernel request", error, Some(request));
    }
    let scrubbed = compact_serde_detail(&error.to_string());
    clamp_chars(
        format!(
            "invalid kernel request ({scrubbed}): use externally tagged JSON in request, for example {{\"ListSessions\":null}}; do not use method/params or type fields"
        ),
        MAX_DECODE_MESSAGE_CHARS,
    )
}

pub fn envelope_detail<T: serde::de::DeserializeOwned>(payload: &Value) -> Option<String> {
    let error = serde_path_to_error::deserialize::<_, T>(payload).err()?;
    let path = error.path();
    if path.iter().next().is_none() {
        Some(error.inner().to_string())
    } else {
        Some(format!("{path}: {}", error.inner()))
    }
}

fn choose_diagnosis(request: &Value, serde_path: &str, serde_detail: &str) -> (String, String) {
    let clean_serde_path = if serde_path == "." { "" } else { serde_path };
    if let Some((schema_path, schema_detail)) = shapes::diagnose_request(request) {
        let schema_depth = path_depth(&schema_path);
        let serde_depth = path_depth(clean_serde_path);
        let opaque_serde = serde_detail.contains("internally tagged enum")
            || serde_detail.contains("did not match any variant")
            || serde_detail.contains("expected one of ");
        if schema_depth > serde_depth || (schema_depth == serde_depth && opaque_serde) {
            return (schema_path, schema_detail);
        }
    }
    (
        clean_serde_path.to_string(),
        compact_serde_detail(serde_detail),
    )
}

fn path_depth(path: &str) -> usize {
    if path.is_empty() {
        0
    } else {
        path.split('.').count()
    }
}

fn compact_serde_detail(detail: &str) -> String {
    let detail = scrub_serde_values(detail);
    // Keep serde's error crisp when an enum has dozens of variants.
    if let Some((head, list)) = detail.split_once(", expected one of ") {
        let items: Vec<&str> = list.split(", ").take(6).collect();
        if list.split(", ").count() > 6 {
            return format!("{head}, expected one of {}, ...", items.join(", "));
        }
    }
    detail
}

/// Remove caller-supplied literal values that serde echoes in decode errors
/// (`string "..."`, `integer \`...\``, `floating point \`...\``, `boolean \`...\``,
/// `character \`...\``, `unknown variant \`...\``) so private request values never leak.
fn scrub_serde_values(detail: &str) -> String {
    let mut out = String::with_capacity(detail.len());
    let mut rest = detail;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("unknown variant `") {
            out.push_str("unknown variant");
            if let Some(idx) = after.find("`, expected ") {
                rest = &after[idx + 1..];
            } else if let Some(idx) = after.rfind('`') {
                rest = &after[idx + 1..];
            } else {
                rest = "";
            }
            continue;
        }
        if let Some(after) = rest.strip_prefix("string \"") {
            out.push_str("a string");
            rest = skip_quoted_literal(after);
            continue;
        }
        let mut matched_backtick = false;
        for (prefix, replacement) in [
            ("integer `", "an integer"),
            ("floating point `", "a number"),
            ("boolean `", "a boolean"),
            ("character `", "a character"),
        ] {
            if let Some(after) = rest.strip_prefix(prefix) {
                out.push_str(replacement);
                if let Some(idx) = after.find("`, expected ") {
                    rest = &after[idx + 1..];
                } else if let Some(idx) = after.find('`') {
                    rest = &after[idx + 1..];
                } else {
                    rest = "";
                }
                matched_backtick = true;
                break;
            }
        }
        if matched_backtick {
            continue;
        }
        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn skip_quoted_literal(after_open_quote: &str) -> &str {
    let mut chars = after_open_quote.char_indices();
    let mut escaped = false;
    while let Some((idx, ch)) = chars.next() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return &after_open_quote[idx + 1..];
        }
    }
    ""
}

fn format_bounded(prefix: &str, path: &str, detail: &str, example: Option<&str>) -> String {
    let base = if path.is_empty() {
        format!("{prefix}: {detail}")
    } else {
        format!("{prefix}: {path}: {detail}")
    };
    let Some(example) = example else {
        return clamp_chars(base, MAX_DECODE_MESSAGE_CHARS);
    };
    let full = format!("{base}. Example: {example}");
    if full.chars().count() <= MAX_DECODE_MESSAGE_CHARS {
        return full;
    }
    let suffix = format!(". Example: {example}");
    let suffix_len = suffix.chars().count();
    if suffix_len + 32 <= MAX_DECODE_MESSAGE_CHARS {
        let trimmed_base = clamp_chars(base, MAX_DECODE_MESSAGE_CHARS - suffix_len);
        return format!("{trimmed_base}{suffix}");
    }
    clamp_chars(base, MAX_DECODE_MESSAGE_CHARS)
}

fn clamp_chars(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn single_variant_name(request: &Value) -> Option<&str> {
    if let Some(name) = request.as_str() {
        return Some(name);
    }
    let fields = request.as_object()?;
    (fields.len() == 1).then(|| fields.keys().next().unwrap().as_str())
}

fn similar_request_names(unknown: &str) -> Vec<&'static str> {
    let words = |name: &str| -> Vec<String> {
        let mut words = Vec::new();
        for c in name.chars() {
            if c.is_uppercase() || words.is_empty() {
                words.push(String::new());
            }
            if let Some(word) = words.last_mut() {
                word.extend(c.to_lowercase());
            }
        }
        words
    };
    let asked = words(unknown);
    let mut similar: Vec<(usize, bool, &'static str)> = shapes::top_level_variant_names()
        .filter_map(|name| {
            let named = words(name);
            let shared = named
                .iter()
                .filter(|word| word.len() > 2 && asked.contains(word))
                .count();
            (shared > 0).then(|| (shared, named.first() == asked.first(), name))
        })
        .collect();
    similar.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
    similar.into_iter().take(8).map(|(.., name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::LocalDaemonRequest;

    #[test]
    fn request_decode_refusal_distinguishes_unknown_requests_and_bad_fields() {
        for (payload, expected, suggests_upgrade) in [
            (
                r#"{"OpenAppView":{"session_id":"s","installation_id":"todo"}}"#,
                "unknown request type `OpenAppView`",
                true,
            ),
            (
                r#"{"FutureRequest":{}}"#,
                "unknown request type `FutureRequest`",
                true,
            ),
            (
                r#""FutureRequest""#,
                "unknown request type `FutureRequest`",
                true,
            ),
            (
                r#"{"AcceptAppHostAction":{"session_id":"s","operation_id":"o","future":true}}"#,
                "unknown field `future`",
                false,
            ),
            (
                r#"{"AcceptAppHostAction":{"session_id":"s","operation_id":17}}"#,
                "AcceptAppHostAction.operation_id: invalid type: an integer, expected a string",
                false,
            ),
        ] {
            let error = serde_json::from_str::<LocalDaemonRequest>(payload).unwrap_err();
            let request = serde_json::from_str(payload).unwrap();
            let message = message(DECODE_PREFIX, &error, Some(&request));
            assert!(message.contains(expected), "{message}");
            assert_eq!(
                message.contains("update the Chariox client or kernel"),
                suggests_upgrade,
                "{message}"
            );
            assert!(message.chars().count() < 600, "too long: {message}");
        }
    }

    #[test]
    fn room_requests_name_unknown_fields_before_dispatch() {
        let create = serde_json::json!({"workspace_id": "w", "worktree_id": "t"});
        for (extra, field) in [
            (serde_json::json!({"project_id": "p"}), "project_id"),
            (
                serde_json::json!({"agent_defaults": {"provider": "p", "model_id": "m"}}),
                "model_id",
            ),
            (
                serde_json::json!({"project_selection": {"kind": "new", "project_name": "p"}}),
                "project_name",
            ),
            (
                serde_json::json!({"project_selection": {"kind": "default", "project_id": "p"}}),
                "project_id",
            ),
            (
                serde_json::json!({"worktree_placement": {"directory": "d"}}),
                "directory",
            ),
            (serde_json::json!({"setup": {"init_git": true}}), "init_git"),
        ] {
            let mut body = create.clone();
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_unknown_field(serde_json::json!({"CreateSession": body}), field);
        }
        assert_unknown_field(
            serde_json::json!({"DeleteSession": {"session_id": "s"}}),
            "session_id",
        );
        assert_unknown_field(
            serde_json::json!({"GetSessionState": {"session_id": "s", "with_detail": true}}),
            "with_detail",
        );
    }

    fn assert_unknown_field(request: Value, field: &str) {
        let error = serde_json::from_value::<LocalDaemonRequest>(request.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &error, Some(&request));
        assert!(
            reply.contains(&format!("unknown field `{field}`")),
            "{reply}"
        );
        assert!(reply.chars().count() < 600, "too long: {reply}");
    }

    #[test]
    fn room_requests_keep_their_valid_wire_forms() {
        for selection in [
            serde_json::json!({"kind":"default"}),
            serde_json::json!({"kind":"new","name":"project"}),
            serde_json::json!({"kind":"existing","project_id":"p"}),
        ] {
            let request = serde_json::json!({"CreateSession": {
                "workspace_id":"w", "worktree_id":"t", "project_selection":selection,
                "agent_defaults":{"provider":"p","model":"m"},
                "worktree_placement":{"target_directory":"d"},
                "setup":{"git_init":true}
            }});
            let decoded = serde_json::from_value::<LocalDaemonRequest>(request).unwrap();
            assert_eq!(
                serde_json::to_value(decoded).unwrap()["CreateSession"]["project_selection"],
                selection
            );
        }
        for request in [
            serde_json::json!({"DeleteSession":{"session_ref":"s","workspace_id":null}}),
            serde_json::json!({"GetSessionState":{"session_id":"s"}}),
        ] {
            let decoded = serde_json::from_value::<LocalDaemonRequest>(request.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), request);
        }
    }

    #[test]
    fn request_decode_refusal_preserves_syntax_errors() {
        let error = serde_json::from_str::<LocalDaemonRequest>("not json").unwrap_err();
        assert_eq!(
            message(DECODE_PREFIX, &error, None),
            format!("invalid request: {error}")
        );
    }

    #[test]
    fn row2955_internally_tagged_errors_name_exact_nested_path_and_safe_read_example() {
        // 1. Nested internally-tagged field (`Call.command.handler`, never misblamed on `Call.command`).
        // Uses `answer` with a dummy call_id (never a phone number or dialing op).
        for (bad, expected_path, expected_detail) in [
            (
                serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {}}}}),
                "Call.command.handler:",
                "missing field `kind`",
            ),
            (
                serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": "agent"}}}),
                "Call.command.handler:",
                "expected object with `kind`",
            ),
            (
                serde_json::json!({"Call": {"command": {"op": "hangup", "call_id": "c", "extra": 1}}}),
                "Call.command.extra:",
                "unknown field `extra`",
            ),
            (
                serde_json::json!({"Call": {"handler": "agent"}}),
                "Call.handler:",
                "unknown field `handler`",
            ),
        ] {
            let error = serde_json::from_value::<LocalDaemonRequest>(bad.clone()).unwrap_err();
            let reply = message(DECODE_PREFIX, &error, Some(&bad));
            assert!(reply.contains(expected_path), "{reply}");
            assert!(reply.contains(expected_detail), "{reply}");
            assert!(
                reply.contains(r#"Example: {"Call":{"command":{"op":"status"}}}"#),
                "Call example must stay the read-only status form: {reply}"
            );
            assert!(
                reply.chars().count() < 600,
                "reply exceeded 600 chars: {reply}"
            );
        }

        // 2. Harmless read op (`history`) missing `limit` shows the exact `history` example.
        let history_missing = serde_json::json!({"Call": {"command": {"op": "history"}}});
        let err =
            serde_json::from_value::<LocalDaemonRequest>(history_missing.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&history_missing));
        assert!(reply.contains("Call.command:"), "{reply}");
        assert!(reply.contains("missing field `limit`"), "{reply}");
        assert!(
            reply.contains(r#"Example: {"Call":{"command":{"limit":1,"op":"history"}}}"#)
                || reply.contains(r#"Example: {"Call":{"command":{"op":"history","limit":1}}}"#),
            "{reply}"
        );
        assert!(reply.chars().count() < 600, "{reply}");

        // 3. Another internally-tagged request (`Assistants`, `Store`) gets exact path + read example.
        let bad_assistants = serde_json::json!({"Assistants": {"action": "rename"}});
        let err = serde_json::from_value::<LocalDaemonRequest>(bad_assistants.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&bad_assistants));
        assert!(reply.contains("Assistants:"), "{reply}");
        assert!(reply.contains("missing field"), "{reply}");
        assert!(
            reply.contains(r#"Example: {"Assistants":{"action":"list"}}"#),
            "{reply}"
        );
        assert!(reply.chars().count() < 600, "{reply}");

        // 4. `tool_message` (`chariox_kernel_request`) uses the exact same diagnostic and never hardcodes AliasSession.
        let bad_call = serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {}}}});
        let err = serde_json::from_value::<LocalDaemonRequest>(bad_call.clone()).unwrap_err();
        let tool_reply = tool_message(&err, &bad_call);
        assert!(tool_reply.contains("Call.command.handler:"), "{tool_reply}");
        assert!(
            tool_reply.contains(r#"Example: {"Call":{"command":{"op":"status"}}}"#),
            "{tool_reply}"
        );
        assert!(!tool_reply.contains("AliasSession"), "{tool_reply}");
        assert!(tool_reply.chars().count() < 600, "{tool_reply}");

        // 5. Mutating ops whose names end in a read noun (`set_policy`, `set_default`, `ensure_default`)
        // must still emit read-only examples (`status` / `list`), never mutating examples.
        let bad_set_policy = serde_json::json!({"Call": {"command": {"op": "set_policy"}}});
        let err = serde_json::from_value::<LocalDaemonRequest>(bad_set_policy.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&bad_set_policy));
        assert!(
            reply.contains(r#"Example: {"Call":{"command":{"op":"status"}}}"#),
            "{reply}"
        );
        assert!(reply.chars().count() < 600, "{reply}");

        let bad_set_default = serde_json::json!({"Assistants": {"action": "set_default"}});
        let err =
            serde_json::from_value::<LocalDaemonRequest>(bad_set_default.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&bad_set_default));
        assert!(
            reply.contains(r#"Example: {"Assistants":{"action":"list"}}"#),
            "{reply}"
        );
        assert!(reply.chars().count() < 600, "{reply}");

        // 6. Required nullable field (`deserialize_with = "Option::deserialize"`) accepts `null`
        // so diagnostics point at the actually missing sibling field, while omission is still required.
        let deadline_null =
            serde_json::json!({"SetAgentDeadline": {"session_id": "s", "deadline_ms": null}});
        let err = serde_json::from_value::<LocalDaemonRequest>(deadline_null.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&deadline_null));
        assert!(reply.contains("SetAgentDeadline:"), "{reply}");
        assert!(reply.contains("missing field `agent_id`"), "{reply}");
        assert!(reply.chars().count() < 600, "{reply}");

        // 6. Enums using `#[serde(rename_all_fields = "camelCase")]` keep camelCase field names.
        let bad_camel = serde_json::json!({
            "StartManagedContextTransfer": {
                "ownerManaged": {
                    "target": {},
                    "contextSelection": {
                        "kernelContext": "empty",
                        "developmentSetup": {"kind": "empty"},
                        "eventConnections": {
                            "kind": "selected",
                            "connectionIds": 123
                        }
                    }
                }
            }
        });
        let err = serde_json::from_value::<LocalDaemonRequest>(bad_camel.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&bad_camel));
        assert!(
            !reply.contains("unknown field `connectionIds`"),
            "camelCase field from rename_all_fields must be recognized: {reply}"
        );
        assert!(
            !reply.contains("connection_ids"),
            "rename_all_fields must not suggest snake_case: {reply}"
        );
        assert!(reply.chars().count() < 600, "{reply}");
    }

    #[test]
    fn row2955_every_local_daemon_request_variant_synthesizes_a_valid_example() {
        let mut count = 0usize;
        let mut failures = Vec::new();
        for name in shapes::top_level_variant_names() {
            count += 1;
            let Some(example) = shapes::example_for_variant(name) else {
                failures.push(format!("{name}: no example"));
                continue;
            };
            if let Err(err) = serde_json::from_value::<LocalDaemonRequest>(example.clone()) {
                failures.push(format!("{name}: {err} (example={example})"));
            }
        }
        assert!(
            count > 400,
            "expected full LocalDaemonRequest table, got {count}"
        );
        assert!(
            failures.is_empty(),
            "{} of {count} request variants produced non-deserializable examples:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn row2955_decode_errors_never_echo_private_request_values_and_owner_vault_avoids_reveal() {
        let probes: &[(&str, Value)] = &[
            (
                "PRIV_LIMIT_TOK_847291",
                serde_json::json!({"Call": {"command": {"op": "history", "limit": "PRIV_LIMIT_TOK_847291"}}}),
            ),
            (
                "PRIV_HANDLER_SEC_551902",
                serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": "PRIV_HANDLER_SEC_551902"}}}),
            ),
            (
                "PRIV_BINDING_VAL_331827",
                serde_json::json!({"OwnerVault": {"action": "create", "use_binding": "PRIV_BINDING_VAL_331827", "value": "PRIV_VAULT_PASS_992014"}}),
            ),
            (
                "PRIV_VAULT_PASS_992014",
                serde_json::json!({"OwnerVault": {"action": "create", "use_binding": "PRIV_BINDING_VAL_331827", "value": "PRIV_VAULT_PASS_992014"}}),
            ),
            (
                "PRIV_BAD_TAG_664209",
                serde_json::json!({"Assistants": {"action": "PRIV_BAD_TAG_664209"}}),
            ),
            (
                "PRIV_VAULT_ORIGIN_887766",
                serde_json::json!({"CreateCredentialVault": {"origin": "PRIV_VAULT_ORIGIN_887766"}}),
            ),
            (
                "PRIV_HANDLER_KIND_443322",
                serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "PRIV_HANDLER_KIND_443322"}}}}),
            ),
            (
                "PRIV_BACKTICK`SECRET\"QUOTE",
                serde_json::json!({"Assistants": {"action": "PRIV_BACKTICK`SECRET\"QUOTE"}}),
            ),
            (
                "9876543210",
                serde_json::json!({"AcceptAppHostAction": {"session_id": "s", "operation_id": 9876543210_u64}}),
            ),
        ];

        for (secret, bad) in probes {
            let err = serde_json::from_value::<LocalDaemonRequest>(bad.clone()).unwrap_err();
            let cli_reply = message(DECODE_PREFIX, &err, Some(bad));
            let mcp_reply = tool_message(&err, bad);
            assert!(
                !cli_reply.contains(secret),
                "CLI decode error echoed private value {secret:?}: {cli_reply}"
            );
            assert!(
                !mcp_reply.contains(secret),
                "MCP decode error echoed private value {secret:?}: {mcp_reply}"
            );
            assert!(cli_reply.chars().count() < 600, "{cli_reply}");
            assert!(mcp_reply.chars().count() < 600, "{mcp_reply}");
        }

        // Also verify raw serde fallback scrubbing with embedded quotes and backticks.
        let scrubbed = compact_serde_detail(
            "invalid type: string \"PRIV\\\"SECRET\", expected a map; unknown variant `PRIV`TAG`, expected one of `a`, `b`",
        );
        assert!(!scrubbed.contains("PRIV"), "{scrubbed}");
        assert!(
            scrubbed.contains("invalid type: a string, expected a map"),
            "{scrubbed}"
        );
        assert!(
            scrubbed.contains("unknown variant, expected one of `a`, `b`"),
            "{scrubbed}"
        );

        // OwnerVault read-first example must never suggest `reveal`.
        let vault_bad = serde_json::json!({"OwnerVault": {"action": "create", "use_binding": "x"}});
        let err = serde_json::from_value::<LocalDaemonRequest>(vault_bad.clone()).unwrap_err();
        let reply = message(DECODE_PREFIX, &err, Some(&vault_bad));
        assert!(
            !reply.contains("\"reveal\""),
            "OwnerVault example must not suggest secret-revealing action: {reply}"
        );
        assert!(
            reply.contains("\"activity\""),
            "OwnerVault example should suggest non-secret activity read: {reply}"
        );
    }
}
