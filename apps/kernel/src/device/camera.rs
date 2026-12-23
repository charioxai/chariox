// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel Camera service: single authority for the built-in Camera App and agents.
//! Owns camera discovery, settings persistence, active in-use tracking, photo/video capture
//! into the machine's Files (`~/Pictures/Camera`), gallery browsing, and agent access rules.
use super::camera_deleted;
use super::camera_linux::LinuxCameraBackend;
use super::camera_media;
use super::camera_mock::VirtualCameraBackend;
use super::camera_thermal::CAMERA_THERMAL_STOP_CODE;
use super::panel::{Followed, Panels};
use crate::error::DaemonError;
use crate::local::{
    CameraActivity, CameraAgentPolicy, CameraCaptureMode, CameraCommand, CameraDevice,
    CameraFacing, CameraFlashMode, CameraMediaItem, CameraMediaKind, CameraPolicy,
    CameraPreviewFrame, CameraResolution, CameraResult, CameraSettings, CameraState, DeviceArea,
    DeviceAvailability,
};
use crate::session::unix_epoch_ms;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

const MAX_TIMER_SECONDS: u8 = 10;
const MIN_VIDEO_SECONDS: u8 = 1;
pub(super) const MAX_VIDEO_SECONDS: u8 = 30;
const DEFAULT_VIDEO_SECONDS: u8 = 3;
const DEFAULT_GALLERY_LIMIT: usize = 60;
const MAX_GALLERY_LIMIT: usize = 200;
const MAX_MEDIA_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PREVIEW_CACHE_ENTRIES: usize = 64;
/// Auto-clear `viewfinder_open` / `in_use` when no preview or capture activity arrives for longer than
/// `ViewfinderStream`'s 5 s idle reaper (e.g. when a browser tab closes and `pagehide` drops the async
/// `StopViewfinder` IPC). Keeps the top-bar camera-in-use privacy pill truthful.
const VIEWFINDER_IDLE_INDICATOR_TIMEOUT: Duration = Duration::from_secs(6);

pub(crate) struct CaptureOutput {
    pub(crate) bytes: Arc<Vec<u8>>,
    pub(crate) size_bytes: u64,
    pub(crate) mime_type: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration_ms: Option<u64>,
}

pub(crate) trait CameraBackend: Send + Sync {
    fn service_name(&self) -> &'static str;
    /// Let go of the camera when the viewfinder closes (a backend that keeps a pipeline running closes it).
    fn stop_preview(&self) {}
    /// Check whether thermal protection requires pausing or refusing the live viewfinder.
    fn check_viewfinder_thermal_stop(&self) -> Result<(), DaemonError> {
        Ok(())
    }
    /// Fast in-memory cached camera list when fresh (or while an active viewfinder holds the sensor),
    /// allowing preview frames to skip a `spawn_blocking` dispatch.
    fn cached_cameras(&self) -> Option<Vec<CameraDevice>> {
        None
    }
    /// Non-blocking warm-up of the viewfinder pipeline so sensor open and auto-exposure settle overlap
    /// with UI/RPC work after `StartViewfinder` or `CapturePhoto`.
    fn warm_preview(
        &self,
        _camera: &CameraDevice,
        _resolution: CameraResolution,
        _zoom_tenths: u16,
    ) {
    }
    /// Non-blocking fast path returning an already-settled viewfinder frame with zero `spawn_blocking`
    /// dispatch or buffer copy when one is waiting.
    fn try_ready_preview_frame(
        &self,
        _camera: &CameraDevice,
        _resolution: CameraResolution,
        _zoom_tenths: u16,
        _flash: CameraFlashMode,
    ) -> Option<CaptureOutput> {
        None
    }
    /// One-shot non-critical warm-up called at daemon boot to populate camera discovery
    /// (`pw-dump` + `libcamerasrc` probe) before the first Camera open.
    fn warm_discovery(&self) {}
    fn discover_cameras(&self) -> Result<Vec<CameraDevice>, DaemonError>;
    fn set_torch(&self, enabled: bool) -> Result<(), DaemonError>;
    fn preview_frame(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
    ) -> Result<CaptureOutput, DaemonError>;
    fn capture_photo(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        output_path: &Path,
    ) -> Result<CaptureOutput, DaemonError>;
    fn capture_video(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        duration_seconds: u8,
        output_path: &Path,
    ) -> Result<CaptureOutput, DaemonError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCameraConfig {
    settings: CameraSettings,
    policy: CameraPolicy,
}

impl Default for PersistedCameraConfig {
    fn default() -> Self {
        Self {
            settings: CameraSettings {
                camera_id: None,
                resolution: None,
                flash: CameraFlashMode::Off,
                timer_seconds: 0,
                zoom_tenths: 10,
                mode: CameraCaptureMode::Photo,
            },
            policy: CameraPolicy {
                allow_agents: CameraAgentPolicy::Allow,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MediaSidecar {
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camera_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facing: Option<CameraFacing>,
}

type PreviewCacheKey = (PathBuf, u64, u64, u32);
type PreviewCacheEntry = (PreviewCacheKey, (Arc<String>, String));

struct CachedGallery {
    limit: usize,
    dir_mtime: Option<SystemTime>,
    items: Vec<CameraMediaItem>,
}

struct InnerState {
    config: PersistedCameraConfig,
    active: CameraActivity,
    in_flight_captures: u32,
    viewfinder_epoch: u64,
    viewfinder_session_seq: u64,
    viewfinder_last_activity: Option<Instant>,
    cached_gallery: Option<CachedGallery>,
    gallery_cache_gen: u64,
    preview_cache: VecDeque<PreviewCacheEntry>,
    preview_cache_gen: u64,
}

pub(crate) struct CameraController {
    backend: Arc<dyn CameraBackend>,
    settings_path: PathBuf,
    save_dir: PathBuf,
    tool_path: Option<OsString>,
    inner: Mutex<InnerState>,
    revision: AtomicU64,
    change_tx: watch::Sender<u64>,
    capture_seq: AtomicU64,
    capture_lock: tokio::sync::Mutex<()>,
    viewfinder_idle_timeout: Duration,
}

impl CameraController {
    pub(crate) fn for_environment(
        settings_dir: &Path,
        runtime_dir: Option<PathBuf>,
        tool_path: Option<OsString>,
        capture_timeout: Duration,
        devices: &crate::device_interface::DeviceRegistry,
    ) -> Self {
        let use_mock = std::env::var("CHARIOX_CAMERA_MOCK")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        let backend: Arc<dyn CameraBackend> = if use_mock {
            Arc::new(VirtualCameraBackend::new())
        } else if let Some(socket) = devices.socket(crate::device_interface::Service::Camera) {
            // A device pack's program serves the cameras.
            Arc::new(super::camera_pack::SocketCameraBackend::new(
                crate::device_interface::PackClient::new(
                    crate::device_interface::Service::Camera,
                    socket,
                ),
            ))
        } else {
            Arc::new(
                LinuxCameraBackend::new(runtime_dir, tool_path.clone(), capture_timeout)
                    .with_quirks(super::camera_linux::CameraQuirks::from_devices(devices)),
            )
        };
        let save_dir = resolve_save_dir(settings_dir);
        let mut controller =
            Self::with_backend(backend, settings_dir.join("camera.json"), save_dir);
        controller.tool_path = tool_path;
        controller
    }

    #[cfg(test)]
    pub(crate) fn with_mock_backend(settings_dir: &Path, save_dir: PathBuf) -> Self {
        Self::with_backend(
            Arc::new(VirtualCameraBackend::new()),
            settings_dir.join("camera.json"),
            save_dir,
        )
    }

    #[cfg(test)]
    pub(crate) fn with_tool_path(mut self, tool_path: Option<OsString>) -> Self {
        self.tool_path = tool_path;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_viewfinder_idle_timeout(mut self, timeout: Duration) -> Self {
        self.viewfinder_idle_timeout = timeout;
        self
    }

    pub(crate) fn with_backend(
        backend: Arc<dyn CameraBackend>,
        settings_path: PathBuf,
        save_dir: PathBuf,
    ) -> Self {
        let config = load_persisted_config(&settings_path);
        camera_deleted::drop_over(&save_dir, unix_epoch_ms());
        let (change_tx, _) = watch::channel(1u64);
        Self {
            backend,
            settings_path,
            save_dir,
            tool_path: None,
            inner: Mutex::new(InnerState {
                config,
                active: CameraActivity::default(),
                in_flight_captures: 0,
                viewfinder_epoch: 0,
                viewfinder_session_seq: 0,
                viewfinder_last_activity: None,
                cached_gallery: None,
                gallery_cache_gen: 0,
                preview_cache: VecDeque::new(),
                preview_cache_gen: 0,
            }),
            revision: AtomicU64::new(1),
            change_tx,
            capture_seq: AtomicU64::new(1),
            capture_lock: tokio::sync::Mutex::new(()),
            viewfinder_idle_timeout: VIEWFINDER_IDLE_INDICATOR_TIMEOUT,
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.change_tx.subscribe()
    }

    /// Populate camera discovery & GStreamer plugin probe once in the background at daemon boot
    /// so the first cold Camera open hits the 5-minute node cache instead of running `pw-dump`
    /// and `gst-inspect-1.0` synchronously (~450-850 ms saved on first open).
    pub(crate) fn warm_discovery_async(self: &Arc<Self>) {
        let backend = self.backend.clone();
        drop(tokio::task::spawn_blocking(move || {
            backend.warm_discovery();
        }));
    }

    pub(crate) fn stop_preview(&self) {
        let mut changed = false;
        if let Ok(mut guard) = self.inner.lock() {
            if guard.active.viewfinder_open {
                changed = true;
            }
            guard.active.viewfinder_open = false;
            guard.viewfinder_last_activity = None;
            guard.viewfinder_epoch = guard.viewfinder_epoch.wrapping_add(1);
            if guard.in_flight_captures == 0 {
                if guard.active.in_use {
                    changed = true;
                }
                guard.active.in_use = false;
                guard.active.recording = false;
                guard.active.active_camera_id = None;
                guard.active.actor = None;
                guard.active.since_ms = None;
            }
        }
        self.backend.stop_preview();
        if changed {
            let next = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = self.change_tx.send(next);
        }
    }

    pub(crate) fn current_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub(crate) async fn wait_for_change(
        &self,
        since_revision: u64,
        timeout: Duration,
    ) -> (bool, u64) {
        let current = self.current_revision();
        if current > since_revision {
            return (true, current);
        }
        let mut rx = self.subscribe();
        let wait = async {
            loop {
                if *rx.borrow() > since_revision {
                    return (true, *rx.borrow());
                }
                if rx.changed().await.is_err() {
                    return (false, self.current_revision());
                }
            }
        };
        match tokio::time::timeout(timeout, wait).await {
            Ok(outcome) => outcome,
            Err(_) => (false, self.current_revision()),
        }
    }

    pub(crate) fn policy(&self) -> CameraPolicy {
        self.inner
            .lock()
            .map(|guard| guard.config.policy)
            .unwrap_or_default()
    }

    pub(crate) async fn availability(&self) -> DeviceAvailability {
        let backend = self.backend.clone();
        let discovered = tokio::task::spawn_blocking(move || backend.discover_cameras()).await;
        match discovered {
            Ok(Ok(cameras)) if !cameras.is_empty() => DeviceAvailability::Available {
                service: self.backend.service_name().into(),
            },
            Ok(Ok(_)) => DeviceAvailability::Absent {
                reason: "No camera detected on this machine.".into(),
            },
            Ok(Err(error)) => DeviceAvailability::Absent {
                reason: error.to_string(),
            },
            Err(_) => DeviceAvailability::Absent {
                reason: "Camera discovery stopped unexpectedly.".into(),
            },
        }
    }

    fn bump_revision(&self, panels: &Panels) -> u64 {
        let next = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.change_tx.send(next);
        panels.tell(Followed::Area(DeviceArea::Camera));
        next
    }

    async fn discover_cameras(&self) -> Result<Vec<CameraDevice>, DaemonError> {
        let backend = self.backend.clone();
        tokio::task::spawn_blocking(move || backend.discover_cameras())
            .await
            .map_err(|_| DaemonError::MachineRequest {
                code: "camera_unavailable".into(),
                message: "Camera discovery stopped unexpectedly.".into(),
            })?
    }

    pub(crate) async fn run(
        self: &Arc<Self>,
        command: CameraCommand,
        actor: &str,
        panels: &Panels,
    ) -> Result<CameraResult, DaemonError> {
        match command {
            CameraCommand::Status {} => {
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::State { state })
            }
            CameraCommand::List {} => {
                let cameras = self.discover_cameras().await?;
                Ok(CameraResult::Cameras { cameras })
            }
            CameraCommand::SetSettings {
                camera_id,
                lens,
                resolution,
                flash,
                timer_seconds,
                zoom_tenths,
                mode,
            } => {
                let cameras = self.discover_cameras().await?;
                let mut torch_change: Option<bool> = None;
                {
                    let mut guard = self.lock_inner()?;
                    let selected = resolve_camera(
                        &cameras,
                        camera_id.as_deref(),
                        lens,
                        guard.config.settings.camera_id.as_deref(),
                    )?;
                    let prev_flash = guard.config.settings.flash;
                    if camera_id.is_some() || lens.is_some() {
                        guard.config.settings.camera_id = Some(selected.id.clone());
                        if guard.active.viewfinder_open {
                            guard.active.active_camera_id = Some(selected.id.clone());
                        }
                        if !selected.has_flash {
                            guard.config.settings.flash = CameraFlashMode::Off;
                        }
                        if guard.config.settings.zoom_tenths > selected.max_zoom_tenths {
                            guard.config.settings.zoom_tenths = selected.max_zoom_tenths;
                        }
                        if guard.config.settings.zoom_tenths < selected.min_zoom_tenths {
                            guard.config.settings.zoom_tenths = selected.min_zoom_tenths;
                        }
                    } else if guard.config.settings.camera_id.is_none() {
                        guard.config.settings.camera_id = Some(selected.id.clone());
                    }

                    if let Some(res) = resolution {
                        validate_resolution(selected, res)?;
                        guard.config.settings.resolution = Some(res);
                    } else if guard
                        .config
                        .settings
                        .resolution
                        .is_some_and(|r| !selected.resolutions.contains(&r))
                    {
                        guard.config.settings.resolution = default_resolution(selected);
                    }

                    if let Some(next_flash) = flash {
                        if next_flash != CameraFlashMode::Off && !selected.has_flash {
                            return Err(DaemonError::MachineRequest {
                                code: "camera_flash_unavailable".into(),
                                message: format!("{} does not have a flash LED.", selected.name),
                            });
                        }
                        guard.config.settings.flash = next_flash;
                    }
                    if prev_flash != guard.config.settings.flash {
                        if guard.config.settings.flash == CameraFlashMode::Torch {
                            torch_change = Some(true);
                        } else if prev_flash == CameraFlashMode::Torch {
                            torch_change = Some(false);
                        }
                    }

                    if let Some(timer) = timer_seconds {
                        if timer > MAX_TIMER_SECONDS {
                            return Err(DaemonError::MachineRequest {
                                code: "camera_invalid_setting".into(),
                                message: format!(
                                    "Timer must be between 0 and {MAX_TIMER_SECONDS} seconds."
                                ),
                            });
                        }
                        guard.config.settings.timer_seconds = timer;
                    }

                    if let Some(zoom) = zoom_tenths {
                        if zoom < selected.min_zoom_tenths || zoom > selected.max_zoom_tenths {
                            return Err(DaemonError::MachineRequest {
                                code: "camera_invalid_setting".into(),
                                message: format!(
                                    "Zoom must be between {:.1}x and {:.1}x for {}.",
                                    f32::from(selected.min_zoom_tenths) / 10.0,
                                    f32::from(selected.max_zoom_tenths) / 10.0,
                                    selected.name
                                ),
                            });
                        }
                        guard.config.settings.zoom_tenths = zoom;
                    }

                    if let Some(next_mode) = mode {
                        guard.config.settings.mode = next_mode;
                    }
                    if guard.active.viewfinder_open {
                        guard.viewfinder_last_activity = Some(Instant::now());
                    }
                    save_persisted_config(&self.settings_path, &guard.config)?;
                }
                if let Some(torch_on) = torch_change {
                    let backend = self.backend.clone();
                    let _ = tokio::task::spawn_blocking(move || backend.set_torch(torch_on)).await;
                }
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::State { state })
            }
            CameraCommand::StartViewfinder { camera_id, lens } => {
                {
                    let backend = self.backend.clone();
                    tokio::task::spawn_blocking(move || backend.check_viewfinder_thermal_stop())
                        .await
                        .map_err(|_| DaemonError::MachineRequest {
                            code: "camera_unavailable".into(),
                            message: "Camera thermal check stopped unexpectedly.".into(),
                        })??;
                }
                let cameras = self.discover_cameras().await?;
                let (session_seq, selected, res, zoom) = {
                    let mut guard = self.lock_inner()?;
                    let selected = resolve_camera(
                        &cameras,
                        camera_id.as_deref(),
                        lens,
                        guard.config.settings.camera_id.as_deref(),
                    )?
                    .clone();
                    guard.config.settings.camera_id = Some(selected.id.clone());
                    if guard.config.settings.resolution.is_none() {
                        guard.config.settings.resolution = default_resolution(&selected);
                    }
                    let res = guard
                        .config
                        .settings
                        .resolution
                        .filter(|r| selected.resolutions.contains(r))
                        .or_else(|| default_resolution(&selected))
                        .unwrap_or(CameraResolution {
                            width: 640,
                            height: 480,
                        });
                    let zoom = guard
                        .config
                        .settings
                        .zoom_tenths
                        .clamp(selected.min_zoom_tenths, selected.max_zoom_tenths);
                    guard.active.viewfinder_open = true;
                    guard.active.in_use = true;
                    guard.active.active_camera_id = Some(selected.id.clone());
                    guard.active.actor = Some(actor.to_owned());
                    if guard.active.since_ms.is_none() {
                        guard.active.since_ms = Some(unix_epoch_ms());
                    }
                    guard.viewfinder_last_activity = Some(Instant::now());
                    guard.viewfinder_session_seq = guard.viewfinder_session_seq.wrapping_add(1);
                    let seq = guard.viewfinder_session_seq;
                    save_persisted_config(&self.settings_path, &guard.config)?;
                    (seq, selected, res, zoom)
                };
                self.spawn_viewfinder_idle_watchdog(session_seq);
                self.warm_viewfinder_if_open(&selected, res, zoom).await;
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::State { state })
            }
            CameraCommand::StopViewfinder {} => {
                let mut disable_torch = false;
                {
                    let mut guard = self.lock_inner()?;
                    guard.active.viewfinder_open = false;
                    guard.viewfinder_last_activity = None;
                    if guard.in_flight_captures == 0 {
                        guard.active.in_use = false;
                        guard.active.recording = false;
                        guard.active.active_camera_id = None;
                        guard.active.actor = None;
                        guard.active.since_ms = None;
                    }
                    if guard.config.settings.flash == CameraFlashMode::Torch {
                        guard.config.settings.flash = CameraFlashMode::Off;
                        disable_torch = true;
                        let _ = save_persisted_config(&self.settings_path, &guard.config);
                    }
                }
                let _capture_guard = self.capture_lock.lock().await;
                {
                    let mut guard = self.lock_inner()?;
                    guard.viewfinder_epoch = guard.viewfinder_epoch.wrapping_add(1);
                }
                if disable_torch {
                    let backend = self.backend.clone();
                    let _ = tokio::task::spawn_blocking(move || backend.set_torch(false)).await;
                }
                {
                    let backend = self.backend.clone();
                    let _ = tokio::task::spawn_blocking(move || backend.stop_preview()).await;
                }
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::State { state })
            }
            CameraCommand::PreviewFrame {} => {
                let mut frame = self.capture_preview_frame(panels).await?;
                let state = self.build_state_inner(DEFAULT_GALLERY_LIMIT, true).await?;
                frame.revision = state.revision;
                Ok(CameraResult::Preview { frame, state })
            }
            CameraCommand::CapturePhoto {
                camera_id,
                lens,
                resolution,
                flash,
                timer_seconds,
                zoom_tenths,
            } => {
                let cameras = self.discover_cameras().await?;
                let (selected, res, eff_flash, eff_zoom, eff_timer) = {
                    let guard = self.lock_inner()?;
                    let selected = resolve_camera(
                        &cameras,
                        camera_id.as_deref(),
                        lens,
                        guard.config.settings.camera_id.as_deref(),
                    )?
                    .clone();
                    let res = match resolution {
                        Some(r) => {
                            validate_resolution(&selected, r)?;
                            r
                        }
                        None => guard
                            .config
                            .settings
                            .resolution
                            .filter(|r| selected.resolutions.contains(r))
                            .or_else(|| default_resolution(&selected))
                            .unwrap_or(CameraResolution {
                                width: 1280,
                                height: 720,
                            }),
                    };
                    let eff_flash = flash.unwrap_or(guard.config.settings.flash);
                    if eff_flash != CameraFlashMode::Off && !selected.has_flash {
                        return Err(DaemonError::MachineRequest {
                            code: "camera_flash_unavailable".into(),
                            message: format!("{} does not have a flash LED.", selected.name),
                        });
                    }
                    let eff_zoom = zoom_tenths
                        .unwrap_or(guard.config.settings.zoom_tenths)
                        .clamp(selected.min_zoom_tenths, selected.max_zoom_tenths);
                    let eff_timer = timer_seconds.unwrap_or(guard.config.settings.timer_seconds);
                    if eff_timer > MAX_TIMER_SECONDS {
                        return Err(DaemonError::MachineRequest {
                            code: "camera_invalid_setting".into(),
                            message: format!(
                                "Timer must be between 0 and {MAX_TIMER_SECONDS} seconds."
                            ),
                        });
                    }
                    (selected, res, eff_flash, eff_zoom, eff_timer)
                };

                let _in_use = self.acquire_capture(&selected.id, actor, false, panels)?;
                if eff_timer > 0 {
                    tokio::time::sleep(Duration::from_secs(u64::from(eff_timer))).await;
                }

                let _capture_guard = self.capture_lock.lock().await;
                self.prepare_save_dir()?;
                let seq = self.capture_seq.fetch_add(1, Ordering::Relaxed);
                let created_at_ms = unix_epoch_ms();
                let ext = if self.backend.service_name().contains("virtual") {
                    "png"
                } else {
                    "jpg"
                };
                let filename = format!("IMG_{created_at_ms}_{seq:04}.{ext}");
                let output_path = self.save_dir.join(&filename);
                let backend = self.backend.clone();
                let cam_clone = selected.clone();
                let path_clone = output_path.clone();
                let output = tokio::task::spawn_blocking(move || {
                    backend.capture_photo(&cam_clone, res, eff_zoom, eff_flash, &path_clone)
                })
                .await
                .map_err(|_| DaemonError::MachineRequest {
                    code: "camera_capture_failed".into(),
                    message: "Photo capture stopped unexpectedly.".into(),
                })??;
                // Overlap viewfinder restart + auto-exposure settle with sidecar write, gallery refresh,
                // and UI shutter flash while we still hold `capture_lock`.
                if let Some((warm_res, warm_zoom)) = self.post_capture_warm_params(&selected, res) {
                    let backend = self.backend.clone();
                    let cam = selected.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        backend.warm_preview(&cam, warm_res, warm_zoom);
                    })
                    .await;
                }
                drop(_capture_guard);
                write_sidecar(
                    &output_path,
                    &MediaSidecar {
                        width: output.width,
                        height: output.height,
                        duration_ms: None,
                        camera_id: Some(selected.id.clone()),
                        facing: Some(selected.facing),
                    },
                );
                let item = CameraMediaItem {
                    path: output_path.display().to_string(),
                    name: filename,
                    kind: CameraMediaKind::Photo,
                    mime_type: output.mime_type,
                    size_bytes: output.size_bytes,
                    created_at_ms,
                    width: output.width,
                    height: output.height,
                    duration_ms: None,
                    camera_id: Some(selected.id),
                    facing: Some(selected.facing),
                };
                drop(_in_use);
                self.invalidate_gallery_cache();
                if item.mime_type == "image/jpeg" {
                    let thumb_controller = Arc::clone(self);
                    let thumb_path = item.path.clone();
                    tokio::spawn(async move {
                        let _ = thumb_controller
                            .read_media_preview(
                                &thumb_path,
                                Some(camera_media::DEFAULT_THUMBNAIL_MAX_DIM),
                            )
                            .await;
                    });
                }
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::Captured { item, state })
            }
            CameraCommand::CaptureVideo {
                duration_seconds,
                camera_id,
                lens,
                resolution,
                flash,
                zoom_tenths,
            } => {
                let dur = duration_seconds.unwrap_or(DEFAULT_VIDEO_SECONDS);
                if !(MIN_VIDEO_SECONDS..=MAX_VIDEO_SECONDS).contains(&dur) {
                    return Err(DaemonError::MachineRequest {
                        code: "camera_invalid_setting".into(),
                        message: format!(
                            "Video duration must be between {MIN_VIDEO_SECONDS} and {MAX_VIDEO_SECONDS} seconds."
                        ),
                    });
                }
                let cameras = self.discover_cameras().await?;
                let (selected, res, eff_flash, eff_zoom) = {
                    let guard = self.lock_inner()?;
                    let selected = resolve_camera(
                        &cameras,
                        camera_id.as_deref(),
                        lens,
                        guard.config.settings.camera_id.as_deref(),
                    )?
                    .clone();
                    let res = match resolution {
                        Some(r) => {
                            validate_resolution(&selected, r)?;
                            r
                        }
                        None => guard
                            .config
                            .settings
                            .resolution
                            .filter(|r| selected.resolutions.contains(r))
                            .or_else(|| default_resolution(&selected))
                            .unwrap_or(CameraResolution {
                                width: 1280,
                                height: 720,
                            }),
                    };
                    let eff_flash = flash.unwrap_or(guard.config.settings.flash);
                    if eff_flash != CameraFlashMode::Off && !selected.has_flash {
                        return Err(DaemonError::MachineRequest {
                            code: "camera_flash_unavailable".into(),
                            message: format!("{} does not have a flash LED.", selected.name),
                        });
                    }
                    let eff_zoom = zoom_tenths
                        .unwrap_or(guard.config.settings.zoom_tenths)
                        .clamp(selected.min_zoom_tenths, selected.max_zoom_tenths);
                    (selected, res, eff_flash, eff_zoom)
                };

                let _in_use = self.acquire_capture(&selected.id, actor, true, panels)?;
                let _capture_guard = self.capture_lock.lock().await;
                self.prepare_save_dir()?;
                let seq = self.capture_seq.fetch_add(1, Ordering::Relaxed);
                let created_at_ms = unix_epoch_ms();
                let filename = format!("VID_{created_at_ms}_{seq:04}.mp4");
                let output_path = self.save_dir.join(&filename);
                let backend = self.backend.clone();
                let cam_clone = selected.clone();
                let path_clone = output_path.clone();
                let output = tokio::task::spawn_blocking(move || {
                    backend.capture_video(&cam_clone, res, eff_zoom, eff_flash, dur, &path_clone)
                })
                .await
                .map_err(|_| DaemonError::MachineRequest {
                    code: "camera_capture_failed".into(),
                    message: "Video capture stopped unexpectedly.".into(),
                })??;
                if let Some((warm_res, warm_zoom)) = self.post_capture_warm_params(&selected, res) {
                    let backend = self.backend.clone();
                    let cam = selected.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        backend.warm_preview(&cam, warm_res, warm_zoom);
                    })
                    .await;
                }
                drop(_capture_guard);
                write_sidecar(
                    &output_path,
                    &MediaSidecar {
                        width: output.width,
                        height: output.height,
                        duration_ms: output.duration_ms,
                        camera_id: Some(selected.id.clone()),
                        facing: Some(selected.facing),
                    },
                );
                let item = CameraMediaItem {
                    path: output_path.display().to_string(),
                    name: filename,
                    kind: CameraMediaKind::Video,
                    mime_type: output.mime_type,
                    size_bytes: output.size_bytes,
                    created_at_ms,
                    width: output.width,
                    height: output.height,
                    duration_ms: output.duration_ms,
                    camera_id: Some(selected.id),
                    facing: Some(selected.facing),
                };
                drop(_in_use);
                self.invalidate_gallery_cache();
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::Captured { item, state })
            }
            CameraCommand::Gallery { limit } => {
                let lim = limit
                    .map(|l| (l as usize).clamp(1, MAX_GALLERY_LIMIT))
                    .unwrap_or(DEFAULT_GALLERY_LIMIT);
                let items = self.scan_gallery(lim);
                Ok(CameraResult::Gallery {
                    items,
                    deleted: camera_deleted::list(&self.save_dir, unix_epoch_ms(), lim),
                    save_dir: self.save_dir.display().to_string(),
                    revision: self.current_revision(),
                })
            }
            CameraCommand::ReadMedia { path } => {
                let canonical = self.resolve_media_path(&path)?;
                let meta =
                    std::fs::metadata(&canonical).map_err(|_| DaemonError::MachineRequest {
                        code: "camera_media_not_found".into(),
                        message: "That photo or video could not be found.".into(),
                    })?;
                if meta.len() > MAX_MEDIA_READ_BYTES {
                    return Err(DaemonError::MachineRequest {
                        code: "camera_media_too_large".into(),
                        message: "That media file is too large to inline; open it from Files."
                            .into(),
                    });
                }
                let bytes =
                    std::fs::read(&canonical).map_err(|error| DaemonError::MachineRequest {
                        code: "camera_media_unreadable".into(),
                        message: format!("Could not read media file: {error}"),
                    })?;
                let item = media_item_from_path(&canonical, &meta).ok_or_else(|| {
                    DaemonError::MachineRequest {
                        code: "camera_media_not_found".into(),
                        message: "Unsupported camera media file.".into(),
                    }
                })?;
                Ok(CameraResult::Media {
                    item,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                })
            }
            CameraCommand::DeleteMedia { path } => {
                let canonical = self.resolve_media_path(&path)?;
                let now_ms = unix_epoch_ms();
                camera_deleted::drop_over(&self.save_dir, now_ms);
                camera_deleted::put_aside(&self.save_dir, &canonical, now_ms).map_err(|error| {
                    DaemonError::MachineRequest {
                        code: "camera_media_delete_failed".into(),
                        message: format!("Could not delete media file: {error}"),
                    }
                })?;
                camera_media::evict_disk_thumbs(&canonical);
                self.invalidate_gallery_cache();
                self.evict_preview_cache(&canonical);
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::Deleted {
                    path: canonical.display().to_string(),
                    state,
                })
            }
            CameraCommand::UndoDelete { path } => {
                let original = self.camera_folder_path(&path)?;
                camera_deleted::bring_back(&self.save_dir, &original, unix_epoch_ms())?;
                self.invalidate_gallery_cache();
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::Restored {
                    path: original.display().to_string(),
                    state,
                })
            }
            CameraCommand::SetPolicy { allow_agents } => {
                {
                    let mut guard = self.lock_inner()?;
                    guard.config.policy.allow_agents = allow_agents;
                    save_persisted_config(&self.settings_path, &guard.config)?;
                }
                self.bump_revision(panels);
                let state = self.build_state(DEFAULT_GALLERY_LIMIT).await?;
                Ok(CameraResult::State { state })
            }
        }
    }

    /// Fast frame-only viewfinder poll for the built-in Camera App: returns just the latest
    /// `CameraPreviewFrame` with the current `revision` and skips `build_state` / gallery scanning.
    pub(crate) async fn preview_frame_only(
        self: &Arc<Self>,
        panels: &Panels,
    ) -> Result<CameraPreviewFrame, DaemonError> {
        self.capture_preview_frame(panels).await
    }

    /// Size-bounded media preview/thumbnail for the built-in Camera App (`device.camera` broker).
    /// Always keeps base64 output safely under `app_catalog::MAX_CALL_BYTES` (512 KiB) and caches
    /// scaled previews in a bounded LRU keyed by `(canonical_path, modified_ms, size_bytes, max_dim)`.
    pub(crate) async fn read_media_preview(
        self: &Arc<Self>,
        path: &str,
        max_dimension: Option<u32>,
    ) -> Result<CameraResult, DaemonError> {
        let canonical = self.resolve_media_path(path)?;
        let meta = std::fs::metadata(&canonical).map_err(|_| DaemonError::MachineRequest {
            code: "camera_media_not_found".into(),
            message: "That photo or video could not be found.".into(),
        })?;
        if meta.len() > MAX_MEDIA_READ_BYTES {
            return Err(DaemonError::MachineRequest {
                code: "camera_media_too_large".into(),
                message: "That media file is too large to inline; open it from Files.".into(),
            });
        }
        let mut item =
            media_item_from_path(&canonical, &meta).ok_or_else(|| DaemonError::MachineRequest {
                code: "camera_media_not_found".into(),
                message: "Unsupported camera media file.".into(),
            })?;
        let max_dim = camera_media::clamp_max_dimension(max_dimension);
        let cache_key: PreviewCacheKey =
            (canonical.clone(), item.created_at_ms, meta.len(), max_dim);
        let cache_gen = {
            let mut guard = self.lock_inner()?;
            if let Some(pos) = guard
                .preview_cache
                .iter()
                .position(|(k, _)| *k == cache_key)
            {
                let entry = guard.preview_cache.remove(pos).expect("entry exists");
                let (encoded, mime) = (Arc::clone(&entry.1 .0), entry.1 .1.clone());
                guard.preview_cache.push_back(entry);
                item.mime_type = mime;
                return Ok(CameraResult::Media {
                    item,
                    data_base64: encoded.as_ref().clone(),
                });
            }
            guard.preview_cache_gen
        };

        let path_clone = canonical.clone();
        let mime_clone = item.mime_type.clone();
        let hint_w = item.width;
        let hint_h = item.height;
        let modified_ms = item.created_at_ms;
        let file_size = meta.len();
        let tool_path = self.tool_path.clone();
        let (bytes, out_mime) = tokio::task::spawn_blocking(move || {
            camera_media::load_bounded_media_preview(&camera_media::MediaPreviewRequest {
                path: &path_clone,
                mime_type: &mime_clone,
                hint_width: hint_w,
                hint_height: hint_h,
                modified_ms,
                file_size,
                max_dim,
                tool_path: tool_path.as_deref(),
            })
        })
        .await
        .map_err(|_| DaemonError::MachineRequest {
            code: "camera_media_unreadable".into(),
            message: "Could not prepare camera media preview.".into(),
        })??;

        let encoded = Arc::new(base64::engine::general_purpose::STANDARD.encode(&bytes));
        if let Ok(mut guard) = self.inner.lock() {
            if guard.preview_cache_gen == cache_gen {
                if let Some(pos) = guard
                    .preview_cache
                    .iter()
                    .position(|(k, _)| *k == cache_key)
                {
                    guard.preview_cache.remove(pos);
                } else if guard.preview_cache.len() >= MAX_PREVIEW_CACHE_ENTRIES {
                    guard.preview_cache.pop_front();
                }
                guard
                    .preview_cache
                    .push_back((cache_key, (Arc::clone(&encoded), out_mime.clone())));
            }
        }
        item.mime_type = out_mime;
        Ok(CameraResult::Media {
            item,
            data_base64: encoded.as_ref().clone(),
        })
    }

    fn evict_preview_cache(&self, canonical: &Path) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.preview_cache.retain(|(k, _)| k.0 != canonical);
            guard.preview_cache_gen = guard.preview_cache_gen.wrapping_add(1);
        }
    }

    async fn warm_viewfinder_if_open(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
    ) {
        let _capture_guard = self.capture_lock.lock().await;
        let should_warm = self
            .inner
            .lock()
            .is_ok_and(|g| g.active.viewfinder_open && g.in_flight_captures == 0);
        if !should_warm {
            return;
        }
        let backend = self.backend.clone();
        let cam = camera.clone();
        let _ = tokio::task::spawn_blocking(move || {
            backend.warm_preview(&cam, resolution, zoom_tenths);
        })
        .await;
    }

    fn post_capture_warm_params(
        &self,
        selected: &CameraDevice,
        fallback_res: CameraResolution,
    ) -> Option<(CameraResolution, u16)> {
        let guard = self.inner.lock().ok()?;
        if !guard.active.viewfinder_open || guard.in_flight_captures != 1 {
            return None;
        }
        let warm_res = guard
            .config
            .settings
            .resolution
            .filter(|r| selected.resolutions.contains(r))
            .or_else(|| default_resolution(selected))
            .unwrap_or(fallback_res);
        let warm_zoom = guard
            .config
            .settings
            .zoom_tenths
            .clamp(selected.min_zoom_tenths, selected.max_zoom_tenths);
        Some((warm_res, warm_zoom))
    }

    async fn capture_preview_frame(
        self: &Arc<Self>,
        panels: &Panels,
    ) -> Result<CameraPreviewFrame, DaemonError> {
        let epoch = {
            let guard = self.lock_inner()?;
            if !guard.active.viewfinder_open {
                return Err(DaemonError::MachineRequest {
                    code: "camera_viewfinder_closed".into(),
                    message: "Camera viewfinder closed.".into(),
                });
            }
            guard.viewfinder_epoch
        };
        let cameras = match self.backend.cached_cameras() {
            Some(cameras) => cameras,
            None => self.discover_cameras().await?,
        };
        let (selected, resolution, zoom_tenths, flash) = {
            let guard = self.lock_inner()?;
            let selected = resolve_camera(
                &cameras,
                None,
                None,
                guard.config.settings.camera_id.as_deref(),
            )?
            .clone();
            let res = guard
                .config
                .settings
                .resolution
                .filter(|r| selected.resolutions.contains(r))
                .or_else(|| default_resolution(&selected))
                .unwrap_or(CameraResolution {
                    width: 640,
                    height: 480,
                });
            let zoom = guard
                .config
                .settings
                .zoom_tenths
                .clamp(selected.min_zoom_tenths, selected.max_zoom_tenths);
            (selected, res, zoom, guard.config.settings.flash)
        };
        let _capture_guard = self.capture_lock.lock().await;
        {
            let mut guard = self.lock_inner()?;
            if guard.viewfinder_epoch != epoch || !guard.active.viewfinder_open {
                return Err(DaemonError::MachineRequest {
                    code: "camera_viewfinder_closed".into(),
                    message: "Camera viewfinder closed.".into(),
                });
            }
            guard.viewfinder_last_activity = Some(Instant::now());
        }
        let output = if let Some(ready) =
            self.backend
                .try_ready_preview_frame(&selected, resolution, zoom_tenths, flash)
        {
            ready
        } else {
            let backend = self.backend.clone();
            let cam_clone = selected.clone();
            let preview_result = tokio::task::spawn_blocking(move || {
                backend.preview_frame(&cam_clone, resolution, zoom_tenths, flash)
            })
            .await
            .map_err(|_| DaemonError::MachineRequest {
                code: "camera_capture_failed".into(),
                message: "Camera preview failed unexpectedly.".into(),
            });
            match preview_result {
                Ok(Ok(output)) => {
                    if let Ok(mut guard) = self.inner.lock() {
                        if guard.active.viewfinder_open {
                            guard.viewfinder_last_activity = Some(Instant::now());
                        }
                    }
                    output
                }
                Ok(Err(err))
                    if matches!(
                        &err,
                        DaemonError::MachineRequest { code, .. }
                            if code == CAMERA_THERMAL_STOP_CODE
                    ) =>
                {
                    let mut disable_torch = false;
                    if let Ok(mut guard) = self.inner.lock() {
                        guard.active.viewfinder_open = false;
                        guard.viewfinder_last_activity = None;
                        guard.viewfinder_epoch = guard.viewfinder_epoch.wrapping_add(1);
                        if guard.in_flight_captures == 0 {
                            guard.active.in_use = false;
                            guard.active.recording = false;
                            guard.active.active_camera_id = None;
                            guard.active.actor = None;
                            guard.active.since_ms = None;
                        }
                        if guard.config.settings.flash == CameraFlashMode::Torch {
                            guard.config.settings.flash = CameraFlashMode::Off;
                            disable_torch = true;
                            let _ = save_persisted_config(&self.settings_path, &guard.config);
                        }
                    }
                    if disable_torch {
                        let backend = self.backend.clone();
                        let _ = tokio::task::spawn_blocking(move || backend.set_torch(false)).await;
                    }
                    self.bump_revision(panels);
                    return Err(err);
                }
                Ok(Err(err)) => {
                    // Refresh activity before dropping capture_lock so a slow failing preview (e.g. a
                    // 10 s sensor stall) does not let the 6 s idle watchdog close the viewfinder.
                    if let Ok(mut guard) = self.inner.lock() {
                        if guard.active.viewfinder_open {
                            guard.viewfinder_last_activity = Some(Instant::now());
                        }
                    }
                    return Err(err);
                }
                Err(err) => {
                    if let Ok(mut guard) = self.inner.lock() {
                        if guard.active.viewfinder_open {
                            guard.viewfinder_last_activity = Some(Instant::now());
                        }
                    }
                    return Err(err);
                }
            }
        };
        Ok(CameraPreviewFrame {
            camera_id: selected.id,
            mime_type: output.mime_type,
            data_base64: base64::engine::general_purpose::STANDARD.encode(output.bytes.as_ref()),
            width: output.width,
            height: output.height,
            timestamp_ms: unix_epoch_ms(),
            revision: self.current_revision(),
        })
    }

    fn invalidate_gallery_cache(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.cached_gallery = None;
            guard.gallery_cache_gen = guard.gallery_cache_gen.wrapping_add(1);
        }
    }

    async fn build_state(&self, gallery_limit: usize) -> Result<CameraState, DaemonError> {
        self.build_state_inner(gallery_limit, false).await
    }

    async fn build_state_inner(
        &self,
        gallery_limit: usize,
        use_cached_gallery: bool,
    ) -> Result<CameraState, DaemonError> {
        let cameras = match self.backend.cached_cameras() {
            Some(cameras) => cameras,
            None => self.discover_cameras().await?,
        };
        let current_dir_mtime = if use_cached_gallery {
            None
        } else {
            std::fs::metadata(&self.save_dir)
                .ok()
                .and_then(|m| m.modified().ok())
        };
        let (settings, active, policy, cached_gallery, cache_gen) = {
            let mut guard = self.lock_inner()?;
            if guard
                .config
                .settings
                .camera_id
                .as_deref()
                .is_none_or(|id| !cameras.iter().any(|c| c.id == id))
            {
                if let Some(first) = cameras.first() {
                    guard.config.settings.camera_id = Some(first.id.clone());
                    if guard.config.settings.resolution.is_none() {
                        guard.config.settings.resolution = default_resolution(first);
                    }
                }
            } else if guard.config.settings.resolution.is_none() {
                if let Some(cam) = guard
                    .config
                    .settings
                    .camera_id
                    .as_deref()
                    .and_then(|id| cameras.iter().find(|c| c.id == id))
                {
                    guard.config.settings.resolution = default_resolution(cam);
                }
            }
            let cached = guard
                .cached_gallery
                .as_ref()
                .filter(|c| {
                    c.limit == gallery_limit
                        && (use_cached_gallery
                            || (c.dir_mtime.is_some() && c.dir_mtime == current_dir_mtime))
                })
                .map(|c| c.items.clone());
            (
                guard.config.settings.clone(),
                guard.active.clone(),
                guard.config.policy,
                cached,
                guard.gallery_cache_gen,
            )
        };
        let gallery = match cached_gallery {
            Some(items) => items,
            None => {
                let save_dir = self.save_dir.clone();
                let (dir_mtime, items) = tokio::task::spawn_blocking(move || {
                    let mtime = std::fs::metadata(&save_dir)
                        .ok()
                        .and_then(|m| m.modified().ok());
                    let items = scan_gallery_dir(&save_dir, gallery_limit);
                    (mtime, items)
                })
                .await
                .unwrap_or_else(|_| (None, Vec::new()));
                if let Ok(mut guard) = self.inner.lock() {
                    if guard.gallery_cache_gen == cache_gen {
                        guard.cached_gallery = Some(CachedGallery {
                            limit: gallery_limit,
                            dir_mtime,
                            items: items.clone(),
                        });
                    }
                }
                items
            }
        };
        Ok(CameraState {
            revision: self.current_revision(),
            cameras,
            settings,
            active,
            policy,
            save_dir: self.save_dir.display().to_string(),
            gallery,
            deleted: camera_deleted::list(&self.save_dir, unix_epoch_ms(), gallery_limit),
        })
    }

    /// Clears `viewfinder_open` and `in_use` when no preview or capture activity arrives for
    /// `self.viewfinder_idle_timeout` (e.g. browser close where `pagehide` drops the async stop IPC).
    fn spawn_viewfinder_idle_watchdog(self: &Arc<Self>, seq: u64) {
        let controller = Arc::clone(self);
        let idle_timeout = self.viewfinder_idle_timeout;
        tokio::spawn(async move {
            loop {
                let sleep_for = {
                    let Ok(guard) = controller.inner.lock() else {
                        return;
                    };
                    if !guard.active.viewfinder_open || guard.viewfinder_session_seq != seq {
                        return;
                    }
                    if guard.in_flight_captures > 0 {
                        idle_timeout
                    } else if let Some(last) = guard.viewfinder_last_activity {
                        let elapsed = last.elapsed();
                        if elapsed >= idle_timeout {
                            Duration::ZERO
                        } else {
                            idle_timeout.saturating_sub(elapsed)
                        }
                    } else {
                        Duration::ZERO
                    }
                };
                if !sleep_for.is_zero() {
                    tokio::time::sleep(sleep_for).await;
                    continue;
                }
                let _capture_guard = controller.capture_lock.lock().await;
                let disable_torch = {
                    let Ok(mut guard) = controller.inner.lock() else {
                        return;
                    };
                    if !guard.active.viewfinder_open || guard.viewfinder_session_seq != seq {
                        return;
                    }
                    if guard.in_flight_captures > 0
                        || guard
                            .viewfinder_last_activity
                            .is_some_and(|last| last.elapsed() < idle_timeout)
                    {
                        continue;
                    }
                    guard.active.viewfinder_open = false;
                    guard.active.in_use = false;
                    guard.active.recording = false;
                    guard.active.active_camera_id = None;
                    guard.active.actor = None;
                    guard.active.since_ms = None;
                    guard.viewfinder_last_activity = None;
                    guard.viewfinder_epoch = guard.viewfinder_epoch.wrapping_add(1);
                    let mut disable_torch = false;
                    if guard.config.settings.flash == CameraFlashMode::Torch {
                        guard.config.settings.flash = CameraFlashMode::Off;
                        disable_torch = true;
                        let _ = save_persisted_config(&controller.settings_path, &guard.config);
                    }
                    disable_torch
                };
                if disable_torch {
                    let backend = controller.backend.clone();
                    let _ = tokio::task::spawn_blocking(move || backend.set_torch(false)).await;
                }
                {
                    let backend = controller.backend.clone();
                    let _ = tokio::task::spawn_blocking(move || backend.stop_preview()).await;
                }
                let next = controller.revision.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = controller.change_tx.send(next);
                return;
            }
        });
    }

    fn lock_inner(&self) -> Result<std::sync::MutexGuard<'_, InnerState>, DaemonError> {
        self.inner.lock().map_err(|_| DaemonError::MachineRequest {
            code: "camera_unavailable".into(),
            message: "Camera state lock was interrupted.".into(),
        })
    }

    fn acquire_capture<'a>(
        &'a self,
        camera_id: &str,
        actor: &str,
        recording: bool,
        panels: &'a Panels,
    ) -> Result<CaptureInUseGuard<'a>, DaemonError> {
        {
            let mut guard = self.lock_inner()?;
            guard.in_flight_captures = guard.in_flight_captures.saturating_add(1);
            guard.active.in_use = true;
            if recording {
                guard.active.recording = true;
            }
            guard.active.active_camera_id = Some(camera_id.to_owned());
            guard.active.actor = Some(actor.to_owned());
            if guard.active.since_ms.is_none() {
                guard.active.since_ms = Some(unix_epoch_ms());
            }
        }
        self.bump_revision(panels);
        Ok(CaptureInUseGuard {
            controller: self,
            panels,
            recording,
        })
    }

    fn scan_gallery(&self, limit: usize) -> Vec<CameraMediaItem> {
        scan_gallery_dir(&self.save_dir, limit)
    }

    fn prepare_save_dir(&self) -> Result<(), DaemonError> {
        std::fs::create_dir_all(&self.save_dir).map_err(|error| DaemonError::MachineRequest {
            code: "camera_storage_unavailable".into(),
            message: format!("Could not prepare camera folder: {error}"),
        })?;
        camera_deleted::drop_over(&self.save_dir, unix_epoch_ms());
        camera_deleted::make_room(&self.save_dir, camera_deleted::ROOM_FOR_CAPTURE_BYTES);
        Ok(())
    }

    /// The file in the camera folder that `raw` names. The file itself may be missing.
    fn camera_folder_path(&self, raw: &str) -> Result<PathBuf, DaemonError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(DaemonError::MachineRequest {
                code: "camera_media_invalid_path".into(),
                message: "Specify a camera media file path.".into(),
            });
        }
        let save_root =
            std::fs::canonicalize(&self.save_dir).map_err(|_| DaemonError::MachineRequest {
                code: "camera_media_not_found".into(),
                message: "No camera media folder exists yet.".into(),
            })?;
        let outside = || DaemonError::MachineRequest {
            code: "camera_media_invalid_path".into(),
            message: "Camera media path must stay inside the Camera folder.".into(),
        };
        let resolved = save_root.join(trimmed);
        let (Some(folder), Some(name)) = (resolved.parent(), resolved.file_name()) else {
            return Err(outside());
        };
        if std::fs::canonicalize(folder).ok().as_ref() != Some(&save_root) {
            return Err(outside());
        }
        Ok(save_root.join(name))
    }

    fn resolve_media_path(&self, raw: &str) -> Result<PathBuf, DaemonError> {
        let path = self.camera_folder_path(raw)?;
        let canonical = std::fs::canonicalize(&path).map_err(|_| DaemonError::MachineRequest {
            code: "camera_media_not_found".into(),
            message: "That photo or video could not be found.".into(),
        })?;
        // A link in the folder may lead out of it.
        if canonical.parent() != path.parent() {
            return Err(DaemonError::MachineRequest {
                code: "camera_media_invalid_path".into(),
                message: "Camera media path must stay inside the Camera folder.".into(),
            });
        }
        Ok(canonical)
    }
}

struct CaptureInUseGuard<'a> {
    controller: &'a CameraController,
    panels: &'a Panels,
    recording: bool,
}

impl Drop for CaptureInUseGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.controller.inner.lock() {
            guard.in_flight_captures = guard.in_flight_captures.saturating_sub(1);
            if self.recording {
                guard.active.recording = false;
            }
            if guard.in_flight_captures == 0 {
                if guard.active.viewfinder_open {
                    guard.viewfinder_last_activity = Some(Instant::now());
                } else {
                    guard.active.in_use = false;
                    guard.active.active_camera_id = None;
                    guard.active.actor = None;
                    guard.active.since_ms = None;
                }
            }
        }
        self.controller.bump_revision(self.panels);
    }
}

fn resolve_save_dir(settings_dir: &Path) -> PathBuf {
    if let Ok(explicit) = std::env::var("CHARIOX_CAMERA_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(home).join("Pictures").join("Camera");
    }
    settings_dir.join("camera-media")
}

fn load_persisted_config(path: &Path) -> PersistedCameraConfig {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_persisted_config(path: &Path, config: &PersistedCameraConfig) -> Result<(), DaemonError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| DaemonError::MachineRequest {
            code: "device_settings_unavailable".into(),
            message: format!("Could not create camera settings folder: {error}"),
        })?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec(config).map_err(|error| DaemonError::MachineRequest {
        code: "device_settings_unavailable".into(),
        message: format!("Could not serialize camera settings: {error}"),
    })?;
    std::fs::write(&tmp, data).map_err(|error| DaemonError::MachineRequest {
        code: "device_settings_unavailable".into(),
        message: format!("Could not save camera settings: {error}"),
    })?;
    std::fs::rename(tmp, path).map_err(|error| DaemonError::MachineRequest {
        code: "device_settings_unavailable".into(),
        message: format!("Could not finalize camera settings: {error}"),
    })
}

fn resolve_camera<'a>(
    cameras: &'a [CameraDevice],
    explicit_id: Option<&str>,
    lens: Option<CameraFacing>,
    current_id: Option<&str>,
) -> Result<&'a CameraDevice, DaemonError> {
    if cameras.is_empty() {
        return Err(DaemonError::MachineRequest {
            code: "camera_unavailable".into(),
            message: "No camera is available on this machine.".into(),
        });
    }
    if let Some(id) = explicit_id {
        return cameras
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "camera_not_found".into(),
                message: format!("Camera '{id}' was not found on this machine."),
            });
    }
    if let Some(facing) = lens {
        return cameras.iter().find(|c| c.facing == facing).ok_or_else(|| {
            DaemonError::MachineRequest {
                code: "camera_not_found".into(),
                message: format!("No {facing:?} camera was found on this machine."),
            }
        });
    }
    if let Some(id) = current_id {
        if let Some(found) = cameras.iter().find(|c| c.id == id) {
            return Ok(found);
        }
    }
    Ok(&cameras[0])
}

fn default_resolution(camera: &CameraDevice) -> Option<CameraResolution> {
    camera
        .resolutions
        .iter()
        .copied()
        .find(|r| r.width == 1280 && r.height == 720)
        .or_else(|| camera.resolutions.first().copied())
}

fn validate_resolution(
    camera: &CameraDevice,
    resolution: CameraResolution,
) -> Result<(), DaemonError> {
    if resolution.width == 0 || resolution.height == 0 {
        return Err(DaemonError::MachineRequest {
            code: "camera_invalid_setting".into(),
            message: "Resolution width and height must be positive.".into(),
        });
    }
    if !camera.resolutions.is_empty() && !camera.resolutions.contains(&resolution) {
        return Err(DaemonError::MachineRequest {
            code: "camera_invalid_setting".into(),
            message: format!(
                "{} does not support {}x{}.",
                camera.name, resolution.width, resolution.height
            ),
        });
    }
    Ok(())
}

pub(super) fn sidecar_path(media_path: &Path) -> PathBuf {
    let mut name = media_path.as_os_str().to_os_string();
    name.push(".meta.json");
    PathBuf::from(name)
}

fn write_sidecar(media_path: &Path, sidecar: &MediaSidecar) {
    if let Ok(bytes) = serde_json::to_vec(sidecar) {
        let _ = std::fs::write(sidecar_path(media_path), bytes);
    }
}

fn read_sidecar(media_path: &Path) -> Option<MediaSidecar> {
    std::fs::read(sidecar_path(media_path))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn scan_gallery_dir(save_dir: &Path, limit: usize) -> Vec<CameraMediaItem> {
    let Ok(entries) = std::fs::read_dir(save_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if let Some(item) = media_item_from_path(&path, &meta) {
            items.push(item);
        }
    }
    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.name.cmp(&a.name))
    });
    items.truncate(limit);
    items
}

/// Whether a file is a photo or a video, and its media type, by its name.
pub(super) fn media_kind(path: &Path) -> Option<(CameraMediaKind, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some((CameraMediaKind::Photo, "image/jpeg")),
        "png" => Some((CameraMediaKind::Photo, "image/png")),
        "mp4" => Some((CameraMediaKind::Video, "video/mp4")),
        "webm" => Some((CameraMediaKind::Video, "video/webm")),
        _ => None,
    }
}

fn media_item_from_path(path: &Path, meta: &std::fs::Metadata) -> Option<CameraMediaItem> {
    let name = path.file_name()?.to_str()?.to_owned();
    if name.ends_with(".meta.json") || name.starts_with('.') {
        return None;
    }
    let (kind, mime_type) = media_kind(path)?;
    let created_at_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let sidecar = read_sidecar(path);
    Some(CameraMediaItem {
        path: path.display().to_string(),
        name,
        kind,
        mime_type: mime_type.into(),
        size_bytes: meta.len(),
        created_at_ms,
        width: sidecar.as_ref().map(|s| s.width).unwrap_or(0),
        height: sidecar.as_ref().map(|s| s.height).unwrap_or(0),
        duration_ms: sidecar.as_ref().and_then(|s| s.duration_ms),
        camera_id: sidecar.as_ref().and_then(|s| s.camera_id.clone()),
        facing: sidecar.as_ref().and_then(|s| s.facing),
    })
}
