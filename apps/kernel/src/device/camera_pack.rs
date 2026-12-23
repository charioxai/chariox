// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Cameras served by a device pack's program over device service v1.

use super::camera::{CameraBackend, CaptureOutput};
use crate::device_interface::wire::services::camera;
use crate::device_interface::PackClient;
use crate::error::DaemonError;
use crate::local::{CameraDevice, CameraFacing, CameraFlashMode, CameraResolution};
use base64::Engine as _;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct SocketCameraBackend {
    client: PackClient,
}

/// A video request records for up to the longest clip the kernel accepts, then encodes and sends it: its deadline is
/// that recording time on top of the client's normal request limit.
fn video_limit(request_limit: Duration) -> Duration {
    request_limit + Duration::from_secs(u64::from(super::camera::MAX_VIDEO_SECONDS))
}

impl SocketCameraBackend {
    pub(crate) fn new(client: PackClient) -> Self {
        Self { client }
    }

    fn capture(
        &self,
        method: &str,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        seconds: Option<u8>,
    ) -> Result<CaptureOutput, DaemonError> {
        let video_client;
        let client = if method == camera::VIDEO {
            video_client = self
                .client
                .clone()
                .with_limit(video_limit(self.client.limit()));
            &video_client
        } else {
            &self.client
        };
        let capture: camera::Capture = client.call(
            method,
            camera::CaptureParams {
                camera_id: camera.id.clone(),
                width: resolution.width,
                height: resolution.height,
                zoom_tenths,
                flash: match flash {
                    CameraFlashMode::Off => camera::Flash::Off,
                    CameraFlashMode::Auto => camera::Flash::Auto,
                    CameraFlashMode::On => camera::Flash::On,
                    CameraFlashMode::Torch => camera::Flash::Torch,
                },
                seconds,
            },
        )?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(capture.data_base64.as_bytes())
            .map_err(|_| DaemonError::RelayTransport {
                operation: "device",
                code: "device_camera_bad_answer".into(),
                message: "The device pack sent a picture that is not base64.".into(),
                retryable: false,
            })?;
        Ok(CaptureOutput {
            size_bytes: bytes.len() as u64,
            bytes: Arc::new(bytes),
            mime_type: capture.mime_type,
            width: capture.width,
            height: capture.height,
            duration_ms: capture.duration_ms,
        })
    }
}

fn write_output(output: &CaptureOutput, path: &Path) -> Result<(), DaemonError> {
    std::fs::write(path, output.bytes.as_slice()).map_err(|error| DaemonError::RelayTransport {
        operation: "device",
        code: "camera_save_failed".into(),
        message: format!("The capture could not be saved: {error}."),
        retryable: true,
    })
}

impl CameraBackend for SocketCameraBackend {
    fn service_name(&self) -> &'static str {
        "Device pack camera"
    }

    fn discover_cameras(&self) -> Result<Vec<CameraDevice>, DaemonError> {
        let cameras: Vec<camera::Camera> = self.client.call(camera::LIST_CAMERAS, Value::Null)?;
        Ok(cameras
            .into_iter()
            .map(|camera| CameraDevice {
                id: camera.id,
                name: camera.label,
                facing: match camera.facing {
                    camera::Facing::Front => CameraFacing::Front,
                    camera::Facing::Back => CameraFacing::Back,
                    camera::Facing::External => CameraFacing::External,
                },
                resolutions: camera
                    .resolutions
                    .into_iter()
                    .map(|resolution| CameraResolution {
                        width: resolution.width,
                        height: resolution.height,
                    })
                    .collect(),
                has_flash: camera.has_flash,
                min_zoom_tenths: camera.min_zoom_tenths,
                max_zoom_tenths: camera.max_zoom_tenths.max(camera.min_zoom_tenths),
                rotation_degrees: camera.rotation_degrees,
            })
            .collect())
    }

    fn set_torch(&self, enabled: bool) -> Result<(), DaemonError> {
        let _: Value = self
            .client
            .call(camera::SET_TORCH, camera::TorchParams { enabled })?;
        Ok(())
    }

    fn preview_frame(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
    ) -> Result<CaptureOutput, DaemonError> {
        self.capture(
            camera::PREVIEW,
            camera,
            resolution,
            zoom_tenths,
            flash,
            None,
        )
    }

    fn capture_photo(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        output_path: &Path,
    ) -> Result<CaptureOutput, DaemonError> {
        let output = self.capture(camera::PHOTO, camera, resolution, zoom_tenths, flash, None)?;
        write_output(&output, output_path)?;
        Ok(output)
    }

    fn capture_video(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        duration_seconds: u8,
        output_path: &Path,
    ) -> Result<CaptureOutput, DaemonError> {
        let output = self.capture(
            camera::VIDEO,
            camera,
            resolution,
            zoom_tenths,
            flash,
            Some(duration_seconds),
        )?;
        write_output(&output, output_path)?;
        // Like the Linux backend: a clip is on disk, not in memory.
        Ok(CaptureOutput {
            bytes: Arc::new(Vec::new()),
            ..output
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_interface::wire::fake::{
        FakePack, FAKE_CLIP_DURATION_MS, FAKE_JPEG, FAKE_MEDIA_HEIGHT, FAKE_MEDIA_WIDTH, FAKE_MP4,
    };
    use crate::device_interface::Service;
    use std::time::Duration;

    #[test]
    fn cameras_over_the_socket_list_capture_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let running = FakePack::serving(&[Service::Camera])
            .listen(dir.path())
            .unwrap();
        let socket = running.manifest.services[&Service::Camera].clone();
        let crate::device_interface::ServiceSource::Socket(socket) = socket else {
            panic!("socket");
        };
        let backend = SocketCameraBackend::new(PackClient::new(Service::Camera, &socket));
        let cameras = backend.discover_cameras().unwrap();
        assert_eq!(cameras.len(), 1);
        assert_eq!(cameras[0].facing, CameraFacing::Back);
        assert_eq!(cameras[0].max_zoom_tenths, 20);
        let resolution = cameras[0].resolutions[0];
        let preview = backend
            .preview_frame(&cameras[0], resolution, 10, CameraFlashMode::Off)
            .unwrap();
        assert_eq!(preview.bytes.as_slice(), FAKE_JPEG);
        let photo_path = dir.path().join("photo.jpg");
        let photo = backend
            .capture_photo(
                &cameras[0],
                resolution,
                10,
                CameraFlashMode::On,
                &photo_path,
            )
            .unwrap();
        assert_eq!(photo.mime_type, "image/jpeg");
        let saved = std::fs::read(&photo_path).unwrap();
        assert_eq!(saved, FAKE_JPEG);
        // The kernel's own JPEG reader (what sizes previews and thumbnails) reads the fake's picture.
        assert_eq!(
            super::super::camera_media::jpeg_dimensions(&saved),
            Some((FAKE_MEDIA_WIDTH, FAKE_MEDIA_HEIGHT))
        );
        assert_eq!(
            (photo.width, photo.height),
            (FAKE_MEDIA_WIDTH, FAKE_MEDIA_HEIGHT)
        );
        let clip_path = dir.path().join("clip.mp4");
        let clip = backend
            .capture_video(
                &cameras[0],
                resolution,
                10,
                CameraFlashMode::Off,
                3,
                &clip_path,
            )
            .unwrap();
        assert_eq!(clip.duration_ms, Some(FAKE_CLIP_DURATION_MS));
        assert!(clip.bytes.is_empty());
        assert_eq!(std::fs::read(&clip_path).unwrap(), FAKE_MP4);
        backend.set_torch(true).unwrap();
        assert!(running.pack.state().torch);
    }

    /// A pack that takes longer than a normal request to answer a video (it records first).
    struct SlowVideo {
        pack: FakePack,
        delay: Duration,
    }

    impl crate::device_interface::wire::server::Handler for SlowVideo {
        fn handle(
            &self,
            service: Service,
            method: &str,
            params: &Value,
        ) -> Result<Value, crate::device_interface::wire::ErrorBody> {
            if method == camera::VIDEO {
                std::thread::sleep(self.delay);
            }
            crate::device_interface::wire::server::Handler::handle(
                &self.pack, service, method, params,
            )
        }
    }

    #[test]
    fn a_longest_video_may_answer_after_the_normal_request_limit() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("camera.sock");
        let limit = Duration::from_millis(200);
        let _server = crate::device_interface::wire::server::spawn(
            &socket,
            Arc::new(SlowVideo {
                pack: FakePack::serving(&[Service::Camera]),
                delay: limit * 4,
            }),
        )
        .unwrap();
        let backend =
            SocketCameraBackend::new(PackClient::new(Service::Camera, &socket).with_limit(limit));
        let cameras = backend.discover_cameras().unwrap();
        let clip_path = dir.path().join("clip.mp4");
        let clip = backend
            .capture_video(
                &cameras[0],
                cameras[0].resolutions[0],
                10,
                CameraFlashMode::Off,
                30, // the longest clip the kernel accepts
                &clip_path,
            )
            .unwrap();
        assert!(clip_path.exists());
        assert!(clip.size_bytes > 0);
    }
}
