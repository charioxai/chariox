//! Kernel-brokered Camera device service channel (`device.camera`) for the built-in Camera App.
//! Routes every App UI operation through the exact same `DeviceServices` camera service used by
//! agents and owner requests. Gated by `capabilities.deviceCamera` and Chariox built-in publisher.
use super::app_event_routing_broker::RoutingHostSlot;
use crate::local::CameraCommand;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

const MAX_WAIT_MS: u64 = 30_000;

#[derive(Clone)]
pub(crate) struct AppDeviceCameraBroker {
    enabled: bool,
    host: RoutingHostSlot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CameraBrokerParams {
    #[serde(default)]
    command: Option<CameraCommand>,
    #[serde(default)]
    preview_frame_only: bool,
    #[serde(default)]
    wait_change_since: Option<u64>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl AppDeviceCameraBroker {
    pub(crate) fn new(enabled: bool, host: RoutingHostSlot) -> Self {
        Self { enabled, host }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !self.enabled {
            return Err(RemoteError {
                code: "CAPABILITY_DENIED".into(),
                message: "This App does not hold the deviceCamera capability.".into(),
                retryable: Some(false),
            });
        }
        let host = self.host.get().ok_or_else(|| RemoteError {
            code: "UNAVAILABLE".into(),
            message: "Kernel camera service is not attached yet.".into(),
            retryable: Some(true),
        })?;
        let params: CameraBrokerParams =
            serde_json::from_value(request.params).map_err(|error| RemoteError {
                code: "INVALID_ARGUMENT".into(),
                message: format!("Invalid device.camera parameters: {error}"),
                retryable: Some(false),
            })?;
        if let Some(since) = params.wait_change_since {
            let timeout =
                Duration::from_millis(params.timeout_ms.unwrap_or(25_000).min(MAX_WAIT_MS));
            let (changed, revision) = host
                .state
                .device_services()
                .wait_camera_change(since, timeout)
                .await;
            return Ok(json!({ "changed": changed, "revision": revision }));
        }
        if params.preview_frame_only {
            let frame = host
                .state
                .device_services()
                .preview_camera_frame_only()
                .await
                .map_err(|error| RemoteError {
                    code: match &error {
                        crate::error::DaemonError::MachineRequest { code, .. } => code.clone(),
                        _ => "CAMERA_ERROR".into(),
                    },
                    message: error.to_string(),
                    retryable: Some(false),
                })?;
            return Ok(json!({ "kind": "preview_frame", "frame": frame }));
        }
        let command = params.command.ok_or_else(|| RemoteError {
            code: "INVALID_ARGUMENT".into(),
            message: "Provide command, waitChangeSince, or previewFrameOnly.".into(),
            retryable: Some(false),
        })?;
        let result = host
            .state
            .device_services()
            .handle_camera_for_actor(command, "ui")
            .await
            .map_err(|error| RemoteError {
                code: match &error {
                    crate::error::DaemonError::MachineRequest { code, .. } => code.clone(),
                    _ => "CAMERA_ERROR".into(),
                },
                message: error.to_string(),
                retryable: Some(false),
            })?;
        serde_json::to_value(result).map_err(|error| RemoteError {
            code: "INTERNAL".into(),
            message: format!("Could not encode camera response: {error}"),
            retryable: Some(false),
        })
    }
}
