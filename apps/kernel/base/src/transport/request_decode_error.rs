// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shape diagnostics shared by the direct and relay request transports.

use serde_json::Value;

/// The prefix of the message for a request that does not parse; the only `invalid_request`
/// text an external grant holder may read.
pub const DECODE_PREFIX: &str = "invalid request";

/// What a refusal says when this kernel does not know the request's name at all; the gateway
/// fan-out reads it as "not applicable here" for a kernel older than the request.
pub const UNKNOWN_REQUEST_TYPE: &str = "unknown request type";

pub fn message(prefix: &str, error: &serde_json::Error, request: Option<&Value>) -> String {
    if let Some(request) = request {
        if let Err(tracked) =
            serde_path_to_error::deserialize::<_, crate::local::LocalDaemonRequest>(request)
        {
            let detail = tracked.inner().to_string();
            let path = tracked.path();
            if path.iter().next().is_none() {
                if let Some(name) = single_variant_name(request) {
                    if detail.starts_with(&format!("unknown variant `{name}`,")) {
                        return format!(
                            "{prefix}: {UNKNOWN_REQUEST_TYPE} `{name}`. This kernel (protocol {}) does not support this request; update the Chariox client or kernel so both match.",
                            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                        );
                    }
                }
            } else {
                return format!("{prefix}: {path}: {detail}");
            }
        }
    }
    format!("{prefix}: {error}")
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

fn single_variant_name(request: &Value) -> Option<&str> {
    if let Some(name) = request.as_str() {
        return Some(name);
    }
    let fields = request.as_object()?;
    (fields.len() == 1).then(|| fields.keys().next().unwrap().as_str())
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
                "AcceptAppHostAction.operation_id: invalid type: integer `17`, expected a string",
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
}
