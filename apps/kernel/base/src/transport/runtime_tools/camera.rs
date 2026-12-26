// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Translate the on-demand `camera` room command to the same kernel `DeviceCommand::Camera`
//! request used by the built-in Camera App and Settings.
use crate::error::DaemonError;
use crate::local::{CameraCommand, DeviceCommand, DeviceRequest, KernelTarget};
use serde_json::{json, Value};

/// Parse `camera <action> ['<json>']` into a `chariox_kernel_request` payload.
pub fn command_request(tokens: &[String]) -> Option<Result<Value, DaemonError>> {
    if tokens.first().map(String::as_str) != Some("camera") {
        return None;
    }
    Some(parse_command_tokens(&tokens[1..]))
}

fn parse_command_tokens(rest: &[String]) -> Result<Value, DaemonError> {
    let invalid = || {
        crate::runtime::kernel_access::error(
            "Usage: camera <status|list|set_settings|capture_photo|capture_video|gallery|set_access> ['<json>']",
        )
    };
    let action = rest.first().map(String::as_str).ok_or_else(invalid)?;
    let mut obj = match rest.get(1) {
        None => serde_json::Map::new(),
        Some(raw) if rest.len() == 2 => serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .ok_or_else(invalid)?,
        Some(_) => return Err(invalid()),
    };
    if let Some(existing) = obj.get("action").and_then(Value::as_str) {
        if existing != action {
            return Err(invalid());
        }
    }
    obj.insert("action".into(), Value::String(action.into()));
    request(Value::Object(obj))
}

pub fn request(mut arguments: Value) -> Result<Value, DaemonError> {
    let invalid = || {
        crate::runtime::kernel_access::error(
            "Choose one machine and a valid camera action (status, list, set_settings, capture_photo, capture_video, gallery, set_access).",
        )
    };
    let obj = arguments.as_object_mut().ok_or_else(invalid)?;
    let kernel = obj.remove("kernel");
    if obj.get("action").and_then(Value::as_str) == Some("set_access") {
        let allow = obj
            .remove("allow")
            .and_then(|value| value.as_bool())
            .ok_or_else(invalid)?;
        obj.remove("action");
        if !obj.is_empty() {
            return Err(invalid());
        }
        let value = if allow { "allow" } else { "off" };
        let mut args = json!({
            "request": {
                "SetAppAgentRule": {
                    "installation_id": crate::durable_state::app_agent_rules::CAMERA_APP_ID,
                    "change": {
                        "switch": {
                            "group": "*",
                            "value": value
                        }
                    }
                }
            }
        });
        if let Some(value) = kernel {
            let name = value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            if !matches!(
                serde_json::from_value::<KernelTarget>(json!(name)),
                Ok(KernelTarget::One(_))
            ) {
                return Err(invalid());
            }
            args["kernel"] = json!(name);
        }
        return Ok(args);
    }
    // Allow natural floating-point `zoom` (e.g. 1.5) and convert to integer `zoom_tenths` (15).
    if let Some(zoom_val) = obj.remove("zoom") {
        if obj.contains_key("zoom_tenths") {
            return Err(invalid());
        }
        let z = zoom_val
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 1.0 && *v <= 10.0)
            .ok_or_else(invalid)?;
        let tenths = (z * 10.0).round() as u16;
        obj.insert("zoom_tenths".into(), json!(tenths));
    }
    let camera: CameraCommand = serde_json::from_value(arguments).map_err(|_| invalid())?;
    // Agents may never delete media through this tool.
    if matches!(
        camera,
        CameraCommand::DeleteMedia { .. }
            | CameraCommand::UndoDelete { .. }
            | CameraCommand::ReadMedia { .. }
            | CameraCommand::StartViewfinder { .. }
            | CameraCommand::StopViewfinder {}
            | CameraCommand::PreviewFrame {}
    ) {
        return Err(invalid());
    }
    let request = DeviceRequest {
        command: DeviceCommand::Camera(camera),
    };
    let mut args = json!({ "request": { "Device": request } });
    if let Some(value) = kernel {
        let name = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        if !matches!(
            serde_json::from_value::<KernelTarget>(json!(name)),
            Ok(KernelTarget::One(_))
        ) {
            return Err(invalid());
        }
        args["kernel"] = json!(name);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_action_targets_single_machine_with_typed_device_request() {
        let args = request(json!({
            "kernel": "phone",
            "action": "set_settings",
            "lens": "front",
            "flash": "off",
            "timer_seconds": 3,
            "zoom": 1.5
        }))
        .unwrap();
        assert_eq!(
            args,
            json!({
                "kernel": "phone",
                "request": {
                    "Device": {
                        "command": {
                            "op": "camera",
                            "action": "set_settings",
                            "lens": "front",
                            "flash": "off",
                            "timer_seconds": 3,
                            "zoom_tenths": 15
                        }
                    }
                }
            })
        );
        for bad in [
            json!({ "action": "delete_media", "path": "/tmp/a.jpg" }),
            json!({ "action": "undo_delete", "path": "/tmp/a.jpg" }),
            json!({ "action": "capture_photo", "kernel": "all" }),
            json!({ "action": "status", "kernel": "   " }),
            json!({ "action": "capture_photo", "zoom": 1.5, "zoom_tenths": 15 }),
            json!({ "action": "capture_photo", "extra": true }),
        ] {
            assert!(request(bad.clone()).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn camera_room_command_parses_action_and_optional_json() {
        let tokens: Vec<String> = ["camera", "status"].into_iter().map(Into::into).collect();
        let status = command_request(&tokens).unwrap().unwrap();
        assert_eq!(
            status,
            json!({"request": {"Device": {"command": {"op": "camera", "action": "status"}}}})
        );

        let tokens: Vec<String> = ["camera", "set_access", r#"{"kernel":"phone","allow":true}"#]
            .into_iter()
            .map(Into::into)
            .collect();
        let enable = command_request(&tokens).unwrap().unwrap();
        assert_eq!(
            enable,
            json!({
                "kernel": "phone",
                "request": {
                    "SetAppAgentRule": {
                        "installation_id": "com.chariox.camera",
                        "change": {
                            "switch": {
                                "group": "*",
                                "value": "allow"
                            }
                        }
                    }
                }
            })
        );
        assert!(request(json!({"action": "set_access"})).is_err());
        assert!(request(json!({"action": "set_access", "allow": true, "extra": 1})).is_err());

        let tokens: Vec<String> = [
            "camera",
            "capture_photo",
            r#"{"kernel":"phone","lens":"back","flash":"auto"}"#,
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let capture = command_request(&tokens).unwrap().unwrap();
        assert_eq!(
            capture,
            json!({
                "kernel": "phone",
                "request": {
                    "Device": {
                        "command": {
                            "op": "camera",
                            "action": "capture_photo",
                            "lens": "back",
                            "flash": "auto"
                        }
                    }
                }
            })
        );

        let missing: Vec<String> = ["camera"].into_iter().map(Into::into).collect();
        assert!(command_request(&missing).unwrap().is_err());
        let other: Vec<String> = ["agent", "list"].into_iter().map(Into::into).collect();
        assert!(command_request(&other).is_none());
    }
}
