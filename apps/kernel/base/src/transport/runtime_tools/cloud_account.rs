// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! On-demand runtime tool specification and argument parser for managing this
//! machine's Chariox Cloud account (status, connect, cancel sign-in, sign out).

use serde::Deserialize;
use serde_json::{json, Value};

use super::RuntimeToolSpec;
use crate::error::DaemonError;

pub const NAME: &str = "chariox.cloud_account";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudAccountAction {
    Status,
    Connect,
    Cancel,
    SignOut,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CloudAccountArguments {
    action: CloudAccountAction,
}

pub fn is_tool_name(name: &str) -> bool {
    matches!(
        name,
        NAME | "chariox_cloud_account" | "mcp__chariox__chariox_cloud_account"
    )
}

pub fn spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: NAME.into(),
        description:
            "Check, connect, cancel sign-in, or sign out this machine's Chariox Cloud account."
                .into(),
        input_schema: json!({
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "connect", "cancel", "sign_out"]
                }
            }
        }),
    }
}

pub fn parse_action(arguments: Value) -> Result<CloudAccountAction, DaemonError> {
    serde_json::from_value::<CloudAccountArguments>(arguments)
        .map(|parsed| parsed.action)
        .map_err(|_| DaemonError::MachineRequest {
            code: "invalid_request".into(),
            message: "chariox.cloud_account requires action: status, connect, cancel, or sign_out."
                .into(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_account_spec_and_argument_validation() {
        let tool = spec();
        assert_eq!(tool.name, NAME);
        assert!(tool.description.len() <= 90, "keep tool description short");
        for wire in [
            NAME,
            "chariox_cloud_account",
            "mcp__chariox__chariox_cloud_account",
        ] {
            assert!(is_tool_name(wire));
        }
        assert!(!is_tool_name("chariox.device.wifi"));
        assert_eq!(
            parse_action(json!({"action": "status"})).unwrap(),
            CloudAccountAction::Status
        );
        assert_eq!(
            parse_action(json!({"action": "connect"})).unwrap(),
            CloudAccountAction::Connect
        );
        assert_eq!(
            parse_action(json!({"action": "cancel"})).unwrap(),
            CloudAccountAction::Cancel
        );
        assert_eq!(
            parse_action(json!({"action": "sign_out"})).unwrap(),
            CloudAccountAction::SignOut
        );
        for bad in [
            json!({}),
            json!({"action": "approve"}),
            json!({"action": "connect", "api_url": "https://evil.example"}),
            json!({"action": "sign_out", "extra": true}),
        ] {
            assert!(parse_action(bad).is_err());
        }
    }
}
