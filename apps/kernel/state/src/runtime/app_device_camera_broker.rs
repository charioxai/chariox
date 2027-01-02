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
/// Cap plain `read_media` calls coming through the App broker to 1280px / <= 350 KB raw JPEG so
/// responses never exceed `app_catalog::MAX_CALL_BYTES` (512 KiB JSON).
const APP_READ_MEDIA_MAX_DIMENSION: u32 = 1280;

#[derive(Clone)]
pub struct AppDeviceCameraBroker {
    enabled: bool,
    owner: String,
    installation: String,
    host: RoutingHostSlot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadMediaPreviewParams {
    path: String,
    #[serde(default)]
    max_dimension: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CameraBrokerParams {
    #[serde(default)]
    command: Option<CameraCommand>,
    #[serde(default)]
    preview_frame_only: bool,
    #[serde(default)]
    read_media_preview: Option<ReadMediaPreviewParams>,
    #[serde(default)]
    wait_change_since: Option<u64>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

impl AppDeviceCameraBroker {
    pub fn new(enabled: bool, owner: String, installation: String, host: RoutingHostSlot) -> Self {
        Self {
            enabled,
            owner,
            installation,
            host,
        }
    }

    fn require_open_camera_window(
        &self,
        host: &super::app_event_routing_broker::RoutingHost,
    ) -> Result<(), RemoteError> {
        if host
            .state
            .app_control()
            .has_visible_app_view(&self.owner, &self.installation)
        {
            return Ok(());
        }
        Err(RemoteError {
            code: "CAMERA_VIEWFINDER_NO_WINDOW".into(),
            message: "Camera viewfinder requires an open Camera window.".into(),
            retryable: Some(false),
        })
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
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
            self.require_open_camera_window(&host)?;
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
        if let Some(preview) = params.read_media_preview {
            let result = host
                .state
                .device_services()
                .read_camera_media_preview(&preview.path, preview.max_dimension)
                .await
                .map_err(map_camera_error)?;
            return serde_json::to_value(result).map_err(|error| RemoteError {
                code: "INTERNAL".into(),
                message: format!("Could not encode camera response: {error}"),
                retryable: Some(false),
            });
        }
        let command = params.command.ok_or_else(|| RemoteError {
            code: "INVALID_ARGUMENT".into(),
            message: "Provide command, waitChangeSince, previewFrameOnly, or readMediaPreview."
                .into(),
            retryable: Some(false),
        })?;
        let result = match command {
            CameraCommand::ReadMedia { path } => host
                .state
                .device_services()
                .read_camera_media_preview(&path, Some(APP_READ_MEDIA_MAX_DIMENSION))
                .await
                .map_err(map_camera_error)?,
            CameraCommand::StartViewfinder { camera_id, lens } => {
                self.require_open_camera_window(&host)?;
                host.state
                    .app_control()
                    .note_camera_viewfinder_owner(&self.owner, &self.installation);
                let res = match host
                    .state
                    .device_services()
                    .handle_camera_for_actor(
                        CameraCommand::StartViewfinder { camera_id, lens },
                        "ui",
                    )
                    .await
                {
                    Ok(res) => res,
                    Err(err) => {
                        host.state.app_control().clear_camera_viewfinder_owner();
                        return Err(map_camera_error(err));
                    }
                };
                if !host
                    .state
                    .app_control()
                    .has_visible_app_view(&self.owner, &self.installation)
                {
                    host.state.app_control().clear_camera_viewfinder_owner();
                    let _ = host
                        .state
                        .device_services()
                        .handle_camera_for_actor(CameraCommand::StopViewfinder {}, "ui")
                        .await;
                    return Err(RemoteError {
                        code: "CAMERA_VIEWFINDER_NO_WINDOW".into(),
                        message: "Camera viewfinder requires an open Camera window.".into(),
                        retryable: Some(false),
                    });
                }
                host.state
                    .app_control()
                    .note_camera_viewfinder_owner(&self.owner, &self.installation);
                res
            }
            CameraCommand::PreviewFrame {} => {
                self.require_open_camera_window(&host)?;
                host.state
                    .device_services()
                    .handle_camera_for_actor(CameraCommand::PreviewFrame {}, "ui")
                    .await
                    .map_err(map_camera_error)?
            }
            CameraCommand::StopViewfinder {} => {
                host.state.app_control().clear_camera_viewfinder_owner();
                host.state
                    .device_services()
                    .handle_camera_for_actor(CameraCommand::StopViewfinder {}, "ui")
                    .await
                    .map_err(map_camera_error)?
            }
            other => host
                .state
                .device_services()
                .handle_camera_for_actor(other, "ui")
                .await
                .map_err(map_camera_error)?,
        };
        serde_json::to_value(result).map_err(|error| RemoteError {
            code: "INTERNAL".into(),
            message: format!("Could not encode camera response: {error}"),
            retryable: Some(false),
        })
    }
}

fn map_camera_error(error: crate::error::DaemonError) -> RemoteError {
    RemoteError {
        code: match &error {
            crate::error::DaemonError::MachineRequest { code, .. } => code.clone(),
            _ => "CAMERA_ERROR".into(),
        },
        message: error.to_string(),
        retryable: Some(false),
    }
}
