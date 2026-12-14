//! Translate the discoverable Camera action (`chariox.device.camera`) to the same
//! kernel `DeviceCommand::Camera` request used by the built-in Camera App and Settings.
use super::RuntimeToolSpec;
use crate::error::DaemonError;
use crate::local::{CameraCommand, DeviceCommand, DeviceRequest, KernelTarget};
use serde_json::{json, Value};

pub(crate) const NAME: &str = "chariox.device.camera";

pub(crate) fn spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: NAME.into(),
        description: "Control a machine's camera: list lenses, read or change settings (resolution, flash, timer, lens, zoom, mode), take a photo or short video saved to Files, and browse the camera gallery.".into(),
        input_schema: json!({
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "kernel": {
                    "type": "string",
                    "description": "One machine name or ID (for example the phone). Omit for this machine."
                },
                "action": {
                    "type": "string",
                    "enum": ["status", "list", "set_settings", "capture_photo", "capture_video", "gallery"]
                },
                "camera_id": {
                    "type": "string",
                    "description": "Specific camera ID returned by status or list."
                },
                "lens": {
                    "type": "string",
                    "enum": ["back", "front", "external"],
                    "description": "Select camera by facing direction."
                },
                "resolution": {
                    "type": "object",
                    "required": ["width", "height"],
                    "additionalProperties": false,
                    "properties": {
                        "width": { "type": "integer", "minimum": 1 },
                        "height": { "type": "integer", "minimum": 1 }
                    }
                },
                "flash": {
                    "type": "string",
                    "enum": ["off", "auto", "on", "torch"]
                },
                "timer_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 10
                },
                "zoom": {
                    "type": "number",
                    "minimum": 1.0,
                    "maximum": 10.0,
                    "description": "Zoom multiplier (e.g. 1.0, 1.5, 2.0)."
                },
                "zoom_tenths": {
                    "type": "integer",
                    "minimum": 10,
                    "maximum": 100
                },
                "mode": {
                    "type": "string",
                    "enum": ["photo", "video"]
                },
                "duration_seconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 30,
                    "description": "Short video duration in seconds for capture_video (default 3)."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 200
                }
            }
        }),
    }
}

pub(crate) fn request(mut arguments: Value) -> Result<Value, DaemonError> {
    let invalid = || {
        crate::runtime::kernel_access::error(
            "Choose one machine and a valid camera action (status, list, set_settings, capture_photo, capture_video, gallery).",
        )
    };
    let obj = arguments.as_object_mut().ok_or_else(invalid)?;
    let kernel = obj.remove("kernel");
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
    // Agents may never alter the owner's camera policy or delete media through this tool.
    if matches!(
        camera,
        CameraCommand::SetPolicy { .. }
            | CameraCommand::DeleteMedia { .. }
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
            json!({ "action": "set_policy", "allow_agents": "allow" }),
            json!({ "action": "delete_media", "path": "/tmp/a.jpg" }),
            json!({ "action": "capture_photo", "kernel": "all" }),
            json!({ "action": "status", "kernel": "   " }),
            json!({ "action": "capture_photo", "zoom": 1.5, "zoom_tenths": 15 }),
            json!({ "action": "capture_photo", "extra": true }),
        ] {
            assert!(request(bad.clone()).is_err(), "expected error for {bad}");
        }
    }
}
