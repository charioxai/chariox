// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Real Linux camera backend using PipeWire + libcamera + GStreamer and sysfs flash LEDs.
//! Device quirks (sensors that stall, flash LED names, colour calibration) come from the device pack's `camera`
//! data ([`CameraQuirks`]). Verified against the OnePlus 6 (Mobian 13 / sdm845: imx519 back main, imx376 back
//! secondary, imx371 front, qcom-camss, leds_qcom_flash white:flash / yellow:flash) with its pack's values.
use super::camera::{CameraBackend, CaptureOutput};
use super::camera_colour::SensorColourProfile;
use super::camera_settle::{
    jpeg_mean_luma, PhotoExposureSettler, SettleDecision, LIBCAMERA_PHOTO_MAX_FRAMES,
    PHOTO_MAX_SETTLE_WAIT,
};
use super::camera_thermal::{
    thermal_stop_error, CameraThermalGuard, ThermalAction, VIEWFINDER_THERMAL_DOWNSHIFT_FPS,
    VIEWFINDER_THERMAL_DOWNSHIFT_MAX_H, VIEWFINDER_THERMAL_DOWNSHIFT_MAX_W,
};
use super::camera_viewfinder::{JpegFrameExtractor, StreamFailure, ViewfinderStream};
use crate::error::DaemonError;
use crate::local::{CameraDevice, CameraFacing, CameraFlashMode, CameraResolution};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What `run_command_bounded` says when it had to stop the tool.
const TIMED_OUT: &str = "Camera operation timed out.";
/// A viewfinder picture that takes longer than this is a sensor that does not deliver. The phone's working sensors
/// gave their first picture in 0.4-0.5 s (imx376 and imx371, 12-17, the first captures after a PipeWire restart),
/// so this is twenty times the measured time; the tool is stopped with an interrupt first (`STOP_GRACE`).
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a tool that has to stop gets to close its stream before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(3);
/// Pictures a `libcamerasrc` stream has to pass before ending (`identity eos-after` stops on the Nth buffer,
/// keeping N - 1). Auto exposure starts from dark on every start; measured on the OnePlus 6 front sensor (12-17):
/// 4 pictures were pure black, and frame 8 matched frame 40 within 0.5 %, so 8 settles exposure ~133 ms faster
/// than 12 while keeping stable exposure.
pub const LIBCAMERA_SETTLE_FRAMES: u32 = 8;
/// How long a viewfinder pipeline runs without anybody asking for a picture.
const VIEWFINDER_IDLE: Duration = Duration::from_secs(5);
/// A viewfinder pipeline ends itself after this many pictures (about 4-5 minutes at 30 fps), so one that outlives
/// the kernel cannot hold the camera for good; the next request starts a new one.
const VIEWFINDER_MAX_PICTURES: u32 = 8000;
/// Live viewfinder frame-rate cap applied by `videorate drop-only=true` before any pixel transform, so 30 fps
/// sensors never run scaling, conversion or JPEG encoding faster than preview.
pub const VIEWFINDER_MAX_FPS: u32 = 15;
/// Hard upper bound on the viewfinder pre-crop size `videoscale` produces, so digital zoom (`> 2.0x`) never
/// converts or encodes full-sensor frames (e.g. 4K/12MP).
const VIEWFINDER_MAX_SOURCE_W: u32 = 1280;
const VIEWFINDER_MAX_SOURCE_H: u32 = 960;
/// Viewfinder source capsfilter: one plain structure (Row 1361). Multi-structure size/rate/format preference lists
/// made `libcamerasrc` caps negotiation exceed the 10 s preview deadline on the pinned efficiency cores.
const VIEWFINDER_SOURCE_CAPS: &str = "caps=video/x-raw";
/// Software thread caps for GStreamer pixel transforms: keep viewfinder and one-shot captures thermally bounded
/// on mobile SoCs instead of spawning wide multi-stage thread pools across big cores.
const VIEWFINDER_CONVERT_THREADS: u32 = 1;
const VIEWFINDER_SCALE_THREADS: u32 = 2;
const CAPTURE_TRANSFORM_THREADS: u32 = 2;
/// How long the camera list is reused (5 min). Built-in phone sensors do not hot-plug, and every `pw-dump` start
/// makes libcamera configure streams and adds 300-600 ms to cold Camera open; capture failures call
/// `expire_node_list()` to force an immediate refresh.
const NODE_LIST_TTL: Duration = Duration::from_secs(300);
/// How long the last list may still answer when `pw-dump` fails; a PipeWire that restarted has new node serials.
const NODE_LIST_FALLBACK: Duration = Duration::from_secs(600);
/// How long a sensor that stalled stays out of the camera list while another camera of its side remains.
const SENSOR_STALL_MEMORY: Duration = Duration::from_secs(600);

/// The flash LEDs of the Linux LED class naming convention (`<colour>:flash`), used when the device pack names none.
const GENERIC_FLASH_LEDS: [&str; 2] = ["white:flash", "yellow:flash"];

/// Device values for the Linux camera backend, from the device pack's `camera` data
/// (`/usr/lib/chariox/devices/*.json`, `"data": {"camera": {...}}`). A machine without a pack uses none of the quirks.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraQuirks {
    /// `[node.nick, api.libcamera.path]` of sensors left out of discovery: their libcamera node never delivers a
    /// frame, and stopping it with requests queued aborts PipeWire (and the call audio with it).
    pub stall_prone_sensors: Vec<[String; 2]>,
    /// LED class names under `/sys/class/leds` that light the flash; the generic names when absent.
    pub flash_leds: Option<Vec<String>>,
    /// Colour calibration for sensors without libcamera tuning.
    pub colour: Option<super::camera_colour::ColourScope>,
}

impl CameraQuirks {
    pub fn from_devices(devices: &crate::device_interface::DeviceRegistry) -> Self {
        let Some(data) = devices.data(crate::device_interface::Service::Camera) else {
            return Self::default();
        };
        serde_json::from_value(data.clone()).unwrap_or_else(|error| {
            crate::logging::warn_with_fields(
                "device.camera",
                "the device pack's camera data has the wrong shape; no camera quirks are used",
                serde_json::json!({ "error": error.to_string() }),
            );
            Self::default()
        })
    }

    fn flash_led_paths(&self) -> Vec<PathBuf> {
        let names: Vec<&str> = match &self.flash_leds {
            Some(names) => names.iter().map(String::as_str).collect(),
            None => GENERIC_FLASH_LEDS.to_vec(),
        };
        names
            .into_iter()
            .filter(|name| !name.is_empty() && !name.contains('/') && *name != "..")
            .map(|name| PathBuf::from(format!("/sys/class/leds/{name}/brightness")))
            .collect()
    }

    fn stall_prone(&self, nick: &str, path: &str) -> bool {
        self.stall_prone_sensors
            .iter()
            .any(|[stalled_nick, stalled_path]| stalled_nick == nick && stalled_path == path)
    }
}

#[derive(Debug, Clone)]
pub struct LinuxCameraNode {
    pub device: CameraDevice,
    nick: String,
    pipewire_serial: Option<u64>,
    v4l2_device: Option<PathBuf>,
    /// libcamera's own name of the camera (its device-tree path), for GStreamer's `libcamerasrc`.
    libcamera_name: Option<String>,
}

pub struct LinuxCameraBackend {
    runtime_dir: Option<PathBuf>,
    tool_path: Option<OsString>,
    capture_timeout: Duration,
    /// Cameras that stalled, and when: a sensor that never delivers (the OnePlus 6 rear imx519 can hang) must not
    /// stay the default and block the viewfinder and the shutter.
    stalled: Mutex<HashMap<String, Instant>>,
    /// The last camera list PipeWire gave. A `pw-dump` that fails while a camera is busy must not send the next
    /// request to raw v4l2, which cannot work on a libcamera sensor pipeline.
    last_pipewire_nodes: Mutex<Option<(Instant, Vec<LinuxCameraNode>)>>,
    /// Brightness files of the torch LEDs.
    flash_leds: Vec<PathBuf>,
    /// The device pack's camera values.
    quirks: CameraQuirks,
    /// Whether GStreamer's `libcamerasrc` is installed, asked once. With it libcamera runs inside the capture
    /// process: a stall that makes libcamera abort ends that process, not PipeWire and the call audio with it.
    libcamerasrc: std::sync::OnceLock<bool>,
    /// The running viewfinder pipeline, when `libcamerasrc` is used.
    viewfinder: ViewfinderStream,
    /// Deadline for one viewfinder picture (startup or fresh frame after a mid-stream stall).
    preview_timeout: Duration,
    /// Linux thermal guard: downshifts live preview to `640x360 @ 10 fps` after 20 s >= 60 C and
    /// stops preview cleanly at >= 70 C.
    thermal: CameraThermalGuard,
}

impl LinuxCameraBackend {
    pub fn new(
        runtime_dir: Option<PathBuf>,
        tool_path: Option<OsString>,
        capture_timeout: Duration,
    ) -> Self {
        Self {
            runtime_dir,
            tool_path,
            capture_timeout,
            stalled: Mutex::new(HashMap::new()),
            last_pipewire_nodes: Mutex::new(None),
            flash_leds: CameraQuirks::default().flash_led_paths(),
            quirks: CameraQuirks::default(),
            libcamerasrc: std::sync::OnceLock::new(),
            viewfinder: ViewfinderStream::new(VIEWFINDER_IDLE),
            preview_timeout: PREVIEW_TIMEOUT,
            thermal: CameraThermalGuard::new(),
        }
    }

    #[cfg(test)]
    pub fn with_thermal_guard(mut self, thermal: CameraThermalGuard) -> Self {
        self.thermal = thermal;
        self
    }

    #[cfg(test)]
    pub fn with_viewfinder_idle(mut self, idle: Duration) -> Self {
        self.viewfinder = ViewfinderStream::new(idle);
        self
    }

    #[cfg(test)]
    pub fn with_preview_timeout(mut self, timeout: Duration) -> Self {
        self.preview_timeout = timeout;
        self
    }

    /// Uses the device pack's camera values (stall-prone sensors, flash LEDs, colour calibration).
    pub fn with_quirks(mut self, quirks: CameraQuirks) -> Self {
        self.flash_leds = quirks.flash_led_paths();
        self.quirks = quirks;
        self
    }

    #[cfg(test)]
    pub fn with_flash_leds(mut self, flash_leds: Vec<PathBuf>) -> Self {
        self.flash_leds = flash_leds;
        self
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        if let Some(dir) = self.effective_runtime_dir() {
            cmd.env("XDG_RUNTIME_DIR", dir);
        }
        if let Some(path) = &self.tool_path {
            cmd.env("PATH", path);
        }
        cmd.stdin(Stdio::null());
        cmd
    }

    fn effective_runtime_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.runtime_dir {
            return Some(dir.clone());
        }
        if let Ok(env_dir) = std::env::var("XDG_RUNTIME_DIR") {
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        #[cfg(unix)]
        {
            let uid = unsafe { libc::geteuid() };
            let candidate = PathBuf::from(format!("/run/user/{uid}"));
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
        None
    }

    fn discover_nodes(&self) -> Result<Vec<LinuxCameraNode>, DaemonError> {
        if self.runtime_dir.is_none() && self.tool_path.is_none() {
            return Ok(Vec::new());
        }
        if let Some(nodes) = self.fresh_nodes() {
            return Ok(nodes);
        }
        // Never disturb PipeWire with a `pw-dump` subprocess while an active `libcamerasrc`
        // viewfinder stream is delivering frames; a capture failure stops the stream and calls
        // `expire_node_list()` so the next request re-queries PipeWire cleanly.
        if self.viewfinder.is_running() {
            if let Some(nodes) = self.cached_pipewire_nodes() {
                return Ok(nodes);
            }
        }
        let has_flash = self.has_writable_flash_led();
        match self.discover_pipewire_nodes(has_flash) {
            Some(nodes) if !nodes.is_empty() => {
                if let Ok(mut last) = self.last_pipewire_nodes.lock() {
                    *last = Some((Instant::now(), nodes.clone()));
                }
                return Ok(nodes);
            }
            // PipeWire answered and lists no camera: the old list is gone, look at the raw v4l2 devices.
            Some(_) => self.forget_node_list(),
            // `pw-dump` itself failed: keep a recent list that worked rather than falling to raw v4l2, as long as
            // PipeWire still runs (a stopped or restarted PipeWire makes the old serials wrong).
            None => {
                if let Some(nodes) = self.recent_nodes() {
                    return Ok(nodes);
                }
                self.forget_node_list();
                // PipeWire is running, so its cameras are libcamera sensors that raw v4l2 cannot read (the VFE
                // nodes fail with "Failed to allocate required memory"): say the service is busy instead. A machine
                // without `pw-dump` can never list PipeWire cameras, so it uses its raw v4l2 devices.
                if self.pipewire_running() && self.pw_dump_installed() {
                    return Err(DaemonError::MachineRequest {
                        code: "camera_unavailable".into(),
                        message: "The camera service is busy. Try again in a moment.".into(),
                    });
                }
            }
        }
        Ok(discover_v4l2_nodes(has_flash))
    }

    /// `None` when `pw-dump` did not give a usable answer.
    fn discover_pipewire_nodes(&self, has_flash: bool) -> Option<Vec<LinuxCameraNode>> {
        let output = match run_command_bounded(self.command("pw-dump"), Duration::from_secs(5)) {
            Ok(out) if out.status.success() => out.stdout,
            _ => return None,
        };
        let parsed = serde_json::from_slice::<Value>(&output).ok()?;
        Some(parse_pipewire_camera_nodes(
            &parsed,
            has_flash,
            &self.quirks,
        ))
    }

    /// The list from the last `pw-dump`, while it is young enough to trust.
    fn fresh_nodes(&self) -> Option<Vec<LinuxCameraNode>> {
        let last = self.last_pipewire_nodes.lock().ok()?;
        let (at, nodes) = last.as_ref()?;
        (at.elapsed() < NODE_LIST_TTL).then(|| nodes.clone())
    }

    /// The last cached PipeWire node list without age check, used only while an active
    /// `libcamerasrc` viewfinder stream is running so live streaming never stalls on `pw-dump`.
    fn cached_pipewire_nodes(&self) -> Option<Vec<LinuxCameraNode>> {
        let last = self.last_pipewire_nodes.lock().ok()?;
        let (_, nodes) = last.as_ref()?;
        (!nodes.is_empty()).then(|| nodes.clone())
    }

    /// The last list, for a `pw-dump` that failed: young enough, and PipeWire still running.
    fn recent_nodes(&self) -> Option<Vec<LinuxCameraNode>> {
        if !self.pipewire_running() {
            return None;
        }
        let last = self.last_pipewire_nodes.lock().ok()?;
        let (at, nodes) = last.as_ref()?;
        (at.elapsed() < NODE_LIST_FALLBACK).then(|| nodes.clone())
    }

    fn forget_node_list(&self) {
        if let Ok(mut last) = self.last_pipewire_nodes.lock() {
            *last = None;
        }
    }

    /// Test helper: make the stored list `by` old.
    #[cfg(test)]
    pub fn age_node_list(&self, by: Duration) {
        if let Ok(mut last) = self.last_pipewire_nodes.lock() {
            if let Some((at, _)) = last.as_mut() {
                *at = Instant::now().checked_sub(by).unwrap_or_else(Instant::now);
            }
        }
    }

    /// After a failed capture the node serials may be old (PipeWire restarted): mark the cached list past
    /// `NODE_LIST_TTL` so the next request re-runs `pw-dump`, without moving an older timestamp forward (so
    /// `NODE_LIST_FALLBACK` still expires on schedule). If monotonic uptime is shorter than `NODE_LIST_TTL`, drop
    /// the cached list outright.
    pub fn expire_node_list(&self) {
        if let Ok(mut last) = self.last_pipewire_nodes.lock() {
            match Instant::now().checked_sub(NODE_LIST_TTL) {
                Some(expired) => {
                    if let Some((at, _)) = last.as_mut() {
                        if *at > expired {
                            *at = expired;
                        }
                    }
                }
                None => *last = None,
            }
        }
    }

    fn libcamerasrc_installed(&self) -> bool {
        *self.libcamerasrc.get_or_init(|| {
            let mut cmd = self.command("gst-inspect-1.0");
            cmd.arg("libcamerasrc");
            run_command_bounded(cmd, Duration::from_secs(5)).is_ok_and(|out| out.status.success())
        })
    }

    fn build_stream_preview_cmd(
        &self,
        node: &LinuxCameraNode,
        libcamera_name: &str,
        plan: ViewfinderPlan,
    ) -> Command {
        let colour = SensorColourProfile::for_sensor(
            &node.nick,
            Some(libcamera_name),
            self.quirks.colour.as_ref(),
        );
        // Single lightweight viewfinder stream (Row 1443):
        // - Request `src::stream-role=view-finder` with one plain `video/x-raw` source capsfilter (Row 1361): a list
        //   of preferred sizes, rates and formats made `libcamerasrc` caps negotiation take ~3 s on big cores and
        //   > 10 s on the pinned efficiency cores, so the OnePlus 6 front imx371 never delivered a frame. Its SoftISP
        //   ignored the preferences anyway (always 4096x2160 ABGR8888, no `FrameDurationLimits`).
        // - `videorate drop-only=true max-rate=15` BEFORE `videoconvert` and `videoscale` caps the rate at zero pixel
        //   cost, and `videoscale` sets the preview size (`plan.source_res`).
        // - Use one bilinear `videoscale` (`method=1`, `n-threads=2`) with a zero-copy `videocrop` for digital zoom
        //   and one `videoflip` + `jpegenc` (no dual-branch `tee`/`funnel` or Lanczos `method=3` in live preview).
        let mut args = vec![
            "libcamerasrc".to_owned(),
            format!("camera-name={libcamera_name}"),
            "src::stream-role=view-finder".to_owned(),
        ];
        args.extend(colour.source_properties().iter().cloned());
        args.extend([
            "!".into(),
            "capsfilter".into(),
            VIEWFINDER_SOURCE_CAPS.into(),
            "!".into(),
            "identity".into(),
            format!("eos-after={VIEWFINDER_MAX_PICTURES}"),
            "!".into(),
            "videorate".into(),
            "drop-only=true".into(),
            format!("max-rate={}", plan.max_fps),
            "!".into(),
            "queue".into(),
            "max-size-buffers=2".into(),
            "leaky=downstream".into(),
        ]);
        args.extend(build_preview_transform_args(
            node.device.rotation_degrees,
            plan,
            &colour,
        ));
        args.extend([
            "!".into(),
            "jpegenc".into(),
            "quality=72".into(),
            "!".into(),
            "fdsink".into(),
            "fd=1".into(),
            "sync=false".into(),
        ]);
        let mut cmd = self.command("gst-launch-1.0");
        colour.apply_to_command(&mut cmd);
        cmd.arg("-q").arg("-e").args(&args);
        cmd
    }

    /// A viewfinder picture from the session's `libcamerasrc` pipeline, streaming JPEGs over stdout (`fdsink fd=1`)
    /// with zero disk I/O. Started when none runs for this camera, size, and zoom.
    fn bound_preview_bytes(
        &self,
        bytes: Arc<Vec<u8>>,
        resolution: CameraResolution,
    ) -> (Arc<Vec<u8>>, CameraResolution) {
        if bytes.len() <= super::camera_media::MAX_APP_MEDIA_RAW_BYTES {
            return (bytes, resolution);
        }
        match super::camera_media::bound_jpeg_bytes(
            bytes.as_ref(),
            resolution.width,
            resolution.height,
            self.tool_path.as_deref(),
        ) {
            Some(bounded) => {
                let bounded_res = super::camera_media::jpeg_dimensions(&bounded)
                    .map(|(width, height)| CameraResolution { width, height })
                    .unwrap_or(resolution);
                (Arc::new(bounded), bounded_res)
            }
            None => (bytes, resolution),
        }
    }

    fn stream_preview(
        &self,
        node: &LinuxCameraNode,
        libcamera_name: &str,
        plan: ViewfinderPlan,
        zoom_tenths: u16,
    ) -> Result<CaptureOutput, DaemonError> {
        let key = plan.key(libcamera_name, zoom_tenths);
        let build_cmd = || self.build_stream_preview_cmd(node, libcamera_name, plan);
        match self
            .viewfinder
            .latest_picture(&key, build_cmd, self.preview_timeout)
        {
            Ok(bytes) => {
                self.mark_delivered(&node.device.id);
                let (bytes, out_res) = self.bound_preview_bytes(bytes, plan.preview_res);
                let size_bytes = bytes.len() as u64;
                Ok(CaptureOutput {
                    bytes,
                    size_bytes,
                    mime_type: "image/jpeg".into(),
                    width: out_res.width,
                    height: out_res.height,
                    duration_ms: None,
                })
            }
            Err(failure) => {
                let (detail, stalled) = match failure {
                    StreamFailure::Stalled => (TIMED_OUT.to_owned(), true),
                    StreamFailure::Failed(detail) => (detail, false),
                };
                if stalled {
                    self.mark_stalled(&node.device.id);
                }
                self.expire_node_list();
                Err(capture_failure("preview", node, &detail, stalled))
            }
        }
    }

    /// Whether `pw-dump` is an executable on the `PATH` the camera tools run with.
    fn pw_dump_installed(&self) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        let path = self
            .tool_path
            .clone()
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join("pw-dump"))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    }

    fn pipewire_running(&self) -> bool {
        self.effective_runtime_dir()
            .is_some_and(|dir| dir.join("pipewire-0").exists())
    }

    fn has_writable_flash_led(&self) -> bool {
        self.flash_leds
            .iter()
            .any(|path| std::fs::OpenOptions::new().write(true).open(path).is_ok())
    }

    fn mark_stalled(&self, camera_id: &str) {
        if let Ok(mut stalled) = self.stalled.lock() {
            stalled.insert(camera_id.to_owned(), Instant::now());
        }
    }

    fn mark_delivered(&self, camera_id: &str) {
        if let Ok(mut stalled) = self.stalled.lock() {
            stalled.remove(camera_id);
        }
    }

    fn resolve_node(&self, camera_id: &str) -> Result<LinuxCameraNode, DaemonError> {
        let nodes = self.discover_nodes()?;
        nodes
            .into_iter()
            .find(|node| node.device.id == camera_id)
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "camera_not_found".into(),
                message: format!("Camera '{camera_id}' is not available on this machine."),
            })
    }

    fn run_gstreamer_photo(
        &self,
        node: &LinuxCameraNode,
        resolution: CameraResolution,
        zoom_tenths: u16,
        output_path: &Path,
        timeout: Duration,
    ) -> Result<u64, DaemonError> {
        let colour = SensorColourProfile::for_sensor(
            &node.nick,
            node.libcamera_name.as_deref(),
            self.quirks.colour.as_ref(),
        );
        if self.libcamerasrc_installed() && node.libcamera_name.is_some() {
            return self.run_gstreamer_libcamera_settled_photo(
                node,
                resolution,
                zoom_tenths,
                output_path,
                timeout,
                &colour,
            );
        }
        let mut args = build_source_args(node, 4, false, &colour)?;
        args.extend(build_transform_args(
            node.device.rotation_degrees,
            resolution,
            zoom_tenths,
            &colour,
        ));
        args.extend([
            "!".into(),
            "jpegenc".into(),
            "quality=85".into(),
            "!".into(),
            "multifilesink".into(),
            format!("location={}", output_path.display()),
            "max-files=1".into(),
        ]);
        let mut cmd = self.command("gst-launch-1.0");
        colour.apply_to_command(&mut cmd);
        // -e: an interrupt ends the stream with EOS, so a stopped capture closes its camera stream cleanly.
        cmd.arg("-q").arg("-e").args(&args);
        let out = match run_command_bounded(cmd, timeout) {
            Ok(out) => out,
            Err(detail) => {
                let stalled = detail == TIMED_OUT;
                if stalled {
                    self.mark_stalled(&node.device.id);
                }
                self.expire_node_list();
                return Err(capture_failure("photo", node, &detail, stalled));
            }
        };
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr);
            self.expire_node_list();
            return Err(capture_failure("photo", node, detail.trim(), false));
        }
        let size_bytes = std::fs::metadata(output_path)
            .map_err(|error| capture_failure("photo", node, &error.to_string(), false))?
            .len();
        self.mark_delivered(&node.device.id);
        Ok(size_bytes)
    }

    /// Streams `libcamerasrc` still JPEGs over stdout (`fdsink fd=1`) and stops as soon as
    /// [`PhotoExposureSettler`] sees brightness stand still (at frame 8 if already settled, or up
    /// to `PHOTO_MAX_SETTLE_WAIT` = 2.5 s in indoor lamplight/dark rooms so auto-exposure is never
    /// cut off mid-ramp and dark rooms never hang).
    fn run_gstreamer_libcamera_settled_photo(
        &self,
        node: &LinuxCameraNode,
        resolution: CameraResolution,
        zoom_tenths: u16,
        output_path: &Path,
        timeout: Duration,
        colour: &SensorColourProfile,
    ) -> Result<u64, DaemonError> {
        use std::io::Read;
        use std::sync::mpsc;

        let mut args = build_source_args(node, LIBCAMERA_PHOTO_MAX_FRAMES, true, colour)?;
        args.extend(build_transform_args(
            node.device.rotation_degrees,
            resolution,
            zoom_tenths,
            colour,
        ));
        args.extend([
            "!".into(),
            "jpegenc".into(),
            "quality=85".into(),
            "!".into(),
            "fdsink".into(),
            "fd=1".into(),
            "sync=false".into(),
        ]);
        let mut cmd = self.command("gst-launch-1.0");
        colour.apply_to_command(&mut cmd);
        cmd.arg("-q")
            .arg("-e")
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|error| {
            self.expire_node_list();
            capture_failure(
                "photo",
                node,
                &format!("Could not start camera tool: {error}"),
                false,
            )
        })?;
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let (frame_tx, frame_rx) = mpsc::sync_channel::<Vec<u8>>(4);
        let stdout_reader = std::thread::spawn(move || {
            let Some(ref mut pipe) = stdout_pipe else {
                return;
            };
            let mut extractor = JpegFrameExtractor::new();
            let mut chunk = [0u8; 64 * 1024];
            let mut closed = false;
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // Keep draining stdout to EOF after `frame_rx` drops so `gst-launch-1.0 -e`
                        // never hits SIGPIPE/EPIPE while `stop_gracefully` tears down `libcamerasrc`.
                        if closed {
                            continue;
                        }
                        extractor.push(&chunk[..n], |jpeg| {
                            if !closed && frame_tx.send(jpeg).is_err() {
                                closed = true;
                            }
                        });
                    }
                }
            }
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let started = Instant::now();
        let overall_deadline = started + timeout;
        let mut first_frame_at: Option<Instant> = None;
        let mut settler = PhotoExposureSettler::default();
        let mut frame_index = 0u32;
        let mut latest_jpeg: Option<Vec<u8>> = None;
        let mut timed_out_without_frame = false;
        let mut ended_by_eof = false;

        loop {
            let now = Instant::now();
            let deadline = match first_frame_at {
                Some(first) => overall_deadline.min(first + PHOTO_MAX_SETTLE_WAIT),
                None => overall_deadline,
            };
            if now >= deadline {
                if latest_jpeg.is_none() {
                    timed_out_without_frame = true;
                }
                break;
            }
            match frame_rx.recv_timeout(deadline - now) {
                Ok(jpeg) => {
                    let first = *first_frame_at.get_or_insert_with(Instant::now);
                    frame_index = frame_index.saturating_add(1);
                    let luma = jpeg_mean_luma(&jpeg);
                    let decision = settler.observe(frame_index, first.elapsed(), luma);
                    latest_jpeg = Some(jpeg);
                    if decision == SettleDecision::TakeNow {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if latest_jpeg.is_none() {
                        timed_out_without_frame = true;
                    }
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    ended_by_eof = true;
                    break;
                }
            }
        }
        drop(frame_rx);
        let eof_exit_status = if ended_by_eof {
            // Stream closed before settling: check the child's exit status so an early
            // pipeline failure after 1..7 dark frames never silently succeeds.
            let wait_until = Instant::now() + STOP_GRACE;
            loop {
                if let Ok(Some(status)) = child.try_wait() {
                    break Some(status);
                }
                if Instant::now() >= wait_until {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            None
        };
        stop_gracefully(&mut child);
        let _ = stdout_reader.join();
        let stderr_bytes = stderr_reader.join().unwrap_or_default();

        if ended_by_eof && eof_exit_status.is_some_and(|status| !status.success()) {
            let detail = String::from_utf8_lossy(&stderr_bytes);
            self.expire_node_list();
            return Err(capture_failure("photo", node, detail.trim(), false));
        }

        if let Some(bytes) = latest_jpeg {
            write_photo_atomic(output_path, &bytes)
                .map_err(|error| capture_failure("photo", node, &error.to_string(), false))?;
            self.mark_delivered(&node.device.id);
            return Ok(bytes.len() as u64);
        }
        if timed_out_without_frame {
            self.mark_stalled(&node.device.id);
            self.expire_node_list();
            return Err(capture_failure("photo", node, TIMED_OUT, true));
        }
        let detail = String::from_utf8_lossy(&stderr_bytes);
        self.expire_node_list();
        Err(capture_failure("photo", node, detail.trim(), false))
    }

    fn run_gstreamer_video(
        &self,
        node: &LinuxCameraNode,
        resolution: CameraResolution,
        zoom_tenths: u16,
        duration_seconds: u8,
        output_path: &Path,
    ) -> Result<u64, DaemonError> {
        let colour = SensorColourProfile::for_sensor(
            &node.nick,
            node.libcamera_name.as_deref(),
            self.quirks.colour.as_ref(),
        );
        let frames = u32::from(duration_seconds.clamp(1, 30)) * 24;
        let mut args = build_source_args(node, frames, self.libcamerasrc_installed(), &colour)?;
        args.extend(build_transform_args(
            node.device.rotation_degrees,
            resolution,
            zoom_tenths,
            &colour,
        ));
        args.extend([
            "!".into(),
            "x264enc".into(),
            "tune=zerolatency".into(),
            "speed-preset=ultrafast".into(),
            "!".into(),
            "mp4mux".into(),
            "!".into(),
            "filesink".into(),
            format!("location={}", output_path.display()),
        ]);
        let mut cmd = self.command("gst-launch-1.0");
        colour.apply_to_command(&mut cmd);
        cmd.arg("-q").arg("-e").args(&args);
        let timeout = self
            .capture_timeout
            .max(Duration::from_secs(u64::from(duration_seconds) + 15));
        let out = match run_command_bounded(cmd, timeout) {
            Ok(out) => out,
            Err(detail) => {
                let stalled = detail == TIMED_OUT;
                if stalled {
                    self.mark_stalled(&node.device.id);
                }
                self.expire_node_list();
                return Err(capture_failure("video", node, &detail, stalled));
            }
        };
        if !out.status.success() {
            let detail = String::from_utf8_lossy(&out.stderr);
            self.expire_node_list();
            return Err(capture_failure("video", node, detail.trim(), false));
        }
        let size_bytes = std::fs::metadata(output_path)
            .map_err(|error| capture_failure("video", node, &error.to_string(), false))?
            .len();
        self.mark_delivered(&node.device.id);
        Ok(size_bytes)
    }
}

impl CameraBackend for LinuxCameraBackend {
    fn service_name(&self) -> &'static str {
        "PipeWire / libcamera"
    }

    fn cached_cameras(&self) -> Option<Vec<CameraDevice>> {
        let nodes = self.fresh_nodes().or_else(|| {
            self.viewfinder
                .is_running()
                .then(|| self.cached_pipewire_nodes())
                .flatten()
        })?;
        let stalled = self
            .stalled
            .lock()
            .map(|stalled| stalled.clone())
            .unwrap_or_default();
        Some(
            drop_stalled(nodes, &stalled, Instant::now())
                .into_iter()
                .map(|node| node.device)
                .collect(),
        )
    }

    fn warm_discovery(&self) {
        let _ = self.libcamerasrc_installed();
        let _ = self.discover_nodes();
    }

    fn discover_cameras(&self) -> Result<Vec<CameraDevice>, DaemonError> {
        let stalled = self
            .stalled
            .lock()
            .map(|stalled| stalled.clone())
            .unwrap_or_default();
        Ok(
            drop_stalled(self.discover_nodes()?, &stalled, Instant::now())
                .into_iter()
                .map(|node| node.device)
                .collect(),
        )
    }

    fn stop_preview(&self) {
        self.viewfinder.stop();
        self.thermal.reset();
    }

    fn check_viewfinder_thermal_stop(&self) -> Result<(), DaemonError> {
        if self.thermal.evaluate() == ThermalAction::Stop {
            self.viewfinder.stop();
            return Err(thermal_stop_error());
        }
        Ok(())
    }

    fn warm_preview(&self, camera: &CameraDevice, resolution: CameraResolution, zoom_tenths: u16) {
        let thermal = self.thermal.evaluate();
        if thermal == ThermalAction::Stop {
            self.viewfinder.stop();
            return;
        }
        let Ok(node) = self.resolve_node(&camera.id) else {
            return;
        };
        if !self.libcamerasrc_installed() {
            return;
        }
        let Some(name) = node.libcamera_name.as_deref() else {
            return;
        };
        let plan = ViewfinderPlan::for_node(
            &node,
            resolution,
            zoom_tenths,
            thermal == ThermalAction::Downshift,
        );
        let key = plan.key(name, zoom_tenths);
        self.viewfinder
            .warm(&key, || self.build_stream_preview_cmd(&node, name, plan));
    }

    fn try_ready_preview_frame(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        _flash: CameraFlashMode,
    ) -> Option<CaptureOutput> {
        if self.libcamerasrc.get() != Some(&true) {
            return None;
        }
        let thermal = self.thermal.evaluate();
        if thermal == ThermalAction::Stop {
            return None;
        }
        let nodes = self
            .fresh_nodes()
            .or_else(|| self.cached_pipewire_nodes())?;
        let node = nodes.into_iter().find(|n| n.device.id == camera.id)?;
        let name = node.libcamera_name.as_deref()?;
        let plan = ViewfinderPlan::for_node(
            &node,
            resolution,
            zoom_tenths,
            thermal == ThermalAction::Downshift,
        );
        let key = plan.key(name, zoom_tenths);
        let bytes = self.viewfinder.try_take_ready(&key)?;
        if bytes.len() > super::camera_media::MAX_APP_MEDIA_RAW_BYTES {
            return None;
        }
        self.mark_delivered(&node.device.id);
        let size_bytes = bytes.len() as u64;
        Some(CaptureOutput {
            bytes,
            size_bytes,
            mime_type: "image/jpeg".into(),
            width: plan.preview_res.width,
            height: plan.preview_res.height,
            duration_ms: None,
        })
    }

    fn set_torch(&self, enabled: bool) -> Result<(), DaemonError> {
        let value = if enabled { "180" } else { "0" };
        let mut wrote_any = false;
        let mut saw_error = false;
        for path in &self.flash_leds {
            if path.exists() {
                match std::fs::write(path, value) {
                    Ok(()) => wrote_any = true,
                    Err(error) => {
                        saw_error = true;
                        super::log_warn(
                            "Camera torch LED write refused",
                            serde_json::json!({"path": path.display().to_string(), "error": error.to_string()}),
                        );
                    }
                }
            }
        }
        if enabled && !wrote_any {
            if !saw_error {
                super::log_warn(
                    "Camera torch LED unavailable",
                    serde_json::json!({
                        "paths": self
                            .flash_leds
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                    }),
                );
            }
            return Err(DaemonError::MachineRequest {
                code: "camera_flash_failed".into(),
                message: "The camera flash did not fire.".into(),
            });
        }
        Ok(())
    }

    fn preview_frame(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        _flash: CameraFlashMode,
    ) -> Result<CaptureOutput, DaemonError> {
        let thermal = self.thermal.evaluate();
        if thermal == ThermalAction::Stop {
            self.viewfinder.stop();
            super::log_warn(
                "Camera viewfinder paused by thermal guard",
                serde_json::json!({"camera": camera.id}),
            );
            return Err(thermal_stop_error());
        }
        let node = self.resolve_node(&camera.id)?;
        let plan = ViewfinderPlan::for_node(
            &node,
            resolution,
            zoom_tenths,
            thermal == ThermalAction::Downshift,
        );
        if let (true, Some(name)) = (
            self.libcamerasrc_installed(),
            node.libcamera_name.as_deref(),
        ) {
            return self.stream_preview(&node, name, plan, zoom_tenths);
        }
        // Switching from a libcamerasrc camera to a PipeWire/V4L2 camera must release the previous stream first.
        self.viewfinder.stop();
        // The PipeWire/V4L2 one-shot path rescales after `videocrop`, so its output dimensions are the
        // full oriented preview resolution (capped to 640x360 when thermal downshift is active).
        let base_preview = preview_resolution(resolution);
        let preview_res = oriented_resolution(
            node.device.rotation_degrees,
            if thermal == ThermalAction::Downshift {
                thermal_downshift_resolution(base_preview)
            } else {
                base_preview
            },
        );
        let tmp = std::env::temp_dir().join(format!(
            "chariox-camera-preview-{}-{}.jpg",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let res =
            self.run_gstreamer_photo(&node, preview_res, zoom_tenths, &tmp, self.preview_timeout);
        let bytes_res = res.and_then(|_| {
            std::fs::read(&tmp)
                .map_err(|error| capture_failure("preview", &node, &error.to_string(), false))
        });
        let _ = std::fs::remove_file(&tmp);
        let (bytes, out_res) = self.bound_preview_bytes(Arc::new(bytes_res?), preview_res);
        let size_bytes = bytes.len() as u64;
        Ok(CaptureOutput {
            bytes,
            size_bytes,
            mime_type: "image/jpeg".into(),
            width: out_res.width,
            height: out_res.height,
            duration_ms: None,
        })
    }

    fn capture_photo(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
        output_path: &Path,
    ) -> Result<CaptureOutput, DaemonError> {
        let node = self.resolve_node(&camera.id)?;
        let out_res = oriented_resolution(node.device.rotation_degrees, resolution);
        // Zero-Shutter-Lag fast path: when flash is off and the live `libcamerasrc` viewfinder is
        // already streaming a matching ZSL branch for `(camera, out_res, zoom)`, save its already-exposed
        // full-resolution JPEG without tearing down or restarting the sensor pipeline (~100 ms vs ~1.05 s).
        if flash == CameraFlashMode::Off && self.libcamerasrc_installed() {
            if let Some(name) = node.libcamera_name.as_deref() {
                let thermal_downshift = self.thermal.evaluate() == ThermalAction::Downshift;
                let plan =
                    ViewfinderPlan::for_node(&node, resolution, zoom_tenths, thermal_downshift);
                if plan.zsl_res == Some(out_res) {
                    let key = plan.key(name, zoom_tenths);
                    let zsl_timeout = self.capture_timeout.min(Duration::from_secs(3));
                    if let Some(Ok(bytes)) = self.viewfinder.capture_zsl(&key, zsl_timeout) {
                        write_photo_atomic(output_path, bytes.as_ref()).map_err(|error| {
                            capture_failure("photo", &node, &error.to_string(), false)
                        })?;
                        self.mark_delivered(&node.device.id);
                        return Ok(CaptureOutput {
                            bytes: Arc::new(Vec::new()),
                            size_bytes: bytes.len() as u64,
                            mime_type: "image/jpeg".into(),
                            width: out_res.width,
                            height: out_res.height,
                            duration_ms: None,
                        });
                    }
                }
            }
        }
        // The camera has one owner at a time: the viewfinder lets go of it for the photo.
        self.viewfinder.stop();
        let pulse_flash =
            camera.has_flash && matches!(flash, CameraFlashMode::On | CameraFlashMode::Auto);
        if pulse_flash {
            self.set_torch(true)?;
        }
        let result = self.run_gstreamer_photo(
            &node,
            out_res,
            zoom_tenths,
            output_path,
            self.capture_timeout,
        );
        if pulse_flash && flash != CameraFlashMode::Torch {
            let _ = self.set_torch(false);
        }
        let size_bytes = result?;
        Ok(CaptureOutput {
            bytes: Arc::new(Vec::new()),
            size_bytes,
            mime_type: "image/jpeg".into(),
            width: out_res.width,
            height: out_res.height,
            duration_ms: None,
        })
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
        let node = self.resolve_node(&camera.id)?;
        let out_res = oriented_resolution(node.device.rotation_degrees, resolution);
        self.viewfinder.stop();
        let torch =
            camera.has_flash && matches!(flash, CameraFlashMode::On | CameraFlashMode::Torch);
        if torch {
            self.set_torch(true)?;
        }
        let result =
            self.run_gstreamer_video(&node, out_res, zoom_tenths, duration_seconds, output_path);
        if torch && flash != CameraFlashMode::Torch {
            let _ = self.set_torch(false);
        }
        let size_bytes = result?;
        Ok(CaptureOutput {
            bytes: Arc::new(Vec::new()),
            size_bytes,
            mime_type: "video/mp4".into(),
            width: out_res.width,
            height: out_res.height,
            duration_ms: Some(u64::from(duration_seconds) * 1000),
        })
    }
}

pub fn parse_pipewire_camera_nodes(
    value: &Value,
    has_flash: bool,
    quirks: &CameraQuirks,
) -> Vec<LinuxCameraNode> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    let mut back_index = 0usize;
    let mut front_index = 0usize;
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(props) = item
            .get("info")
            .and_then(|info| info.get("props"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        if props.get("media.class").and_then(Value::as_str) != Some("Video/Source") {
            continue;
        }
        let api = props
            .get("device.api")
            .and_then(Value::as_str)
            .unwrap_or("");
        let role = props
            .get("media.role")
            .and_then(Value::as_str)
            .unwrap_or("");
        if api != "libcamera" && role != "Camera" {
            continue;
        }
        let Some(serial) = props.get("object.serial").and_then(Value::as_u64) else {
            continue;
        };
        let facing = match props
            .get("api.libcamera.location")
            .and_then(Value::as_str)
            .unwrap_or("")
        {
            "front" => CameraFacing::Front,
            "back" => CameraFacing::Back,
            _ => CameraFacing::External,
        };
        let rotation = props
            .get("api.libcamera.rotation")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u16;
        let nick = props
            .get("node.nick")
            .and_then(Value::as_str)
            .or_else(|| props.get("device.product.name").and_then(Value::as_str))
            .unwrap_or("camera");
        let libcamera_path = props.get("api.libcamera.path").and_then(Value::as_str);
        if api == "libcamera" && libcamera_path.is_some_and(|path| quirks.stall_prone(nick, path)) {
            continue;
        }
        let id = libcamera_path
            .or_else(|| props.get("node.name").and_then(Value::as_str))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("pw-camera-{serial}"));
        let name = match facing {
            CameraFacing::Back => {
                back_index += 1;
                if back_index == 1 {
                    format!("Back Camera ({nick})")
                } else {
                    format!("Back Camera {back_index} ({nick})")
                }
            }
            CameraFacing::Front => {
                front_index += 1;
                if front_index == 1 {
                    format!("Front Camera ({nick})")
                } else {
                    format!("Front Camera {front_index} ({nick})")
                }
            }
            CameraFacing::External => props
                .get("node.description")
                .and_then(Value::as_str)
                .unwrap_or(nick)
                .to_owned(),
        };
        nodes.push(LinuxCameraNode {
            device: CameraDevice {
                id,
                name,
                facing,
                resolutions: standard_resolutions(),
                has_flash: facing == CameraFacing::Back && has_flash,
                min_zoom_tenths: 10,
                max_zoom_tenths: if facing == CameraFacing::Back { 40 } else { 20 },
                rotation_degrees: rotation,
            },
            nick: nick.to_owned(),
            pipewire_serial: Some(serial),
            v4l2_device: None,
            libcamera_name: props
                .get("api.libcamera.path")
                .and_then(Value::as_str)
                .filter(|name| is_plain_libcamera_name(name))
                .map(ToOwned::to_owned),
        });
    }
    // Prefer Back main camera first, then Front, then External.
    nodes.sort_by_key(|n| match n.device.facing {
        CameraFacing::Back => (0u8, n.device.id.clone()),
        CameraFacing::Front => (1u8, n.device.id.clone()),
        CameraFacing::External => (2u8, n.device.id.clone()),
    });
    nodes
}

fn discover_v4l2_nodes(has_flash: bool) -> Vec<LinuxCameraNode> {
    let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("video") {
            continue;
        }
        let label = std::fs::read_to_string(entry.path().join("name"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        let lower = label.to_ascii_lowercase();
        if lower.contains("venus") || lower.contains("codec") || lower.contains("camss") {
            continue;
        }
        let dev = PathBuf::from(format!("/dev/{name}"));
        if !dev.exists() {
            continue;
        }
        let display_name = if label.is_empty() {
            name.clone()
        } else {
            label
        };
        nodes.push(LinuxCameraNode {
            device: CameraDevice {
                id: format!("v4l2:{name}"),
                name: display_name.clone(),
                facing: CameraFacing::External,
                resolutions: standard_resolutions(),
                has_flash,
                min_zoom_tenths: 10,
                max_zoom_tenths: 30,
                rotation_degrees: 0,
            },
            nick: display_name,
            pipewire_serial: None,
            v4l2_device: Some(dev),
            libcamera_name: None,
        });
    }
    nodes
}

fn standard_resolutions() -> Vec<CameraResolution> {
    vec![
        CameraResolution {
            width: 640,
            height: 480,
        },
        CameraResolution {
            width: 1280,
            height: 720,
        },
        CameraResolution {
            width: 1920,
            height: 1080,
        },
    ]
}

fn build_source_args(
    node: &LinuxCameraNode,
    num_buffers: u32,
    libcamerasrc: bool,
    colour: &SensorColourProfile,
) -> Result<Vec<String>, DaemonError> {
    if let (true, Some(name)) = (libcamerasrc, &node.libcamera_name) {
        // `libcamerasrc` has no `num-buffers`; `identity eos-after` ends the stream. The first pictures after a
        // start are black until auto exposure has settled (`LIBCAMERA_SETTLE_FRAMES`).
        let mut args = vec!["libcamerasrc".into(), format!("camera-name={name}")];
        args.extend(colour.source_properties().iter().cloned());
        args.extend([
            "!".into(),
            "identity".into(),
            format!("eos-after={}", num_buffers.max(LIBCAMERA_SETTLE_FRAMES)),
        ]);
        return Ok(args);
    }
    if let Some(serial) = node.pipewire_serial {
        return Ok(vec![
            "pipewiresrc".into(),
            format!("target-object={serial}"),
            format!("num-buffers={num_buffers}"),
        ]);
    }
    if let Some(dev) = &node.v4l2_device {
        return Ok(vec![
            "v4l2src".into(),
            format!("device={}", dev.display()),
            format!("num-buffers={num_buffers}"),
        ]);
    }
    Err(DaemonError::MachineRequest {
        code: "camera_unavailable".into(),
        message: "No PipeWire or V4L2 camera source is available.".into(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewfinderPlan {
    /// Pre-crop, pre-rotation resolution produced by `videoscale` (`<= 1280x960`, or
    /// `<= 640x360` when thermal downshift is active).
    source_res: CameraResolution,
    /// Actual post-crop, pre-rotation resolution emitted by `videocrop` (equals `source_res` at 1.0x zoom).
    cropped_res: CameraResolution,
    /// Actual post-crop, post-rotation preview dimensions reported to clients.
    preview_res: CameraResolution,
    /// Viewfinder frame-rate cap (`15` normally, `10` under thermal downshift).
    max_fps: u32,
    /// Non-`None` only when the actual viewfinder JPEG matches the requested oriented photo dimensions.
    /// High-zoom (`> 2.0x`) and thermally downshifted frames smaller than the requested size return `None`
    /// so photo capture falls back to the dedicated one-shot full-resolution pipeline instead of silently
    /// saving an undersized frame.
    zsl_res: Option<CameraResolution>,
}

impl ViewfinderPlan {
    fn for_node(
        node: &LinuxCameraNode,
        requested: CameraResolution,
        zoom_tenths: u16,
        thermal_downshift: bool,
    ) -> Self {
        let rot = node.device.rotation_degrees;
        let base_sensor = preview_resolution(requested);
        let source_res = if thermal_downshift {
            thermal_downshift_resolution(base_sensor)
        } else {
            preview_source_resolution(base_sensor, zoom_tenths)
        };
        let cropped_res = preview_cropped_resolution(source_res, zoom_tenths);
        let preview_res = oriented_resolution(rot, cropped_res);
        let max_fps = if thermal_downshift {
            VIEWFINDER_THERMAL_DOWNSHIFT_FPS
        } else {
            VIEWFINDER_MAX_FPS
        };
        let requested_oriented = oriented_resolution(rot, requested);
        // Zero-Shutter-Lag reuses the single lightweight viewfinder stream only when the actual
        // post-crop, post-rotation viewfinder frame matches the requested photo dimensions;
        // larger photo resolutions (720p/1080p), clamped high-zoom frames (>2.0x), and thermally
        // downshifted streams stop preview cleanly on shutter and run the dedicated photo pipeline.
        let zsl_res = (requested_oriented == preview_res).then_some(preview_res);
        Self {
            source_res,
            cropped_res,
            preview_res,
            max_fps,
            zsl_res,
        }
    }

    fn key(&self, libcamera_name: &str, zoom_tenths: u16) -> String {
        format!(
            "{libcamera_name}|{}x{}->{}x{}|{zoom_tenths}|{}fps",
            self.source_res.width,
            self.source_res.height,
            self.preview_res.width,
            self.preview_res.height,
            self.max_fps,
        )
    }
}

/// Aspect-preserving even resolution clamped inside `640x360` when thermal downshift is active.
fn thermal_downshift_resolution(base: CameraResolution) -> CameraResolution {
    let w = base.width.max(2);
    let h = base.height.max(2);
    if w <= VIEWFINDER_THERMAL_DOWNSHIFT_MAX_W && h <= VIEWFINDER_THERMAL_DOWNSHIFT_MAX_H {
        return CameraResolution {
            width: (w & !1).max(2),
            height: (h & !1).max(2),
        };
    }
    let scale = (f64::from(VIEWFINDER_THERMAL_DOWNSHIFT_MAX_W) / f64::from(w))
        .min(f64::from(VIEWFINDER_THERMAL_DOWNSHIFT_MAX_H) / f64::from(h));
    CameraResolution {
        width: (((f64::from(w) * scale).round() as u32) & !1).max(2),
        height: (((f64::from(h) * scale).round() as u32) & !1).max(2),
    }
}

/// Aspect-preserving live preview size within 640x480 with even dimensions, so a 16:9 selection previews
/// as 640x360 (`360x640` portrait, ~25-40 KB at quality=72) at up to 15 fps with minimal CPU load.
fn preview_resolution(resolution: CameraResolution) -> CameraResolution {
    let width = resolution.width.max(1);
    let height = resolution.height.max(1);
    if width <= 640 && height <= 480 {
        return CameraResolution {
            width: width.max(320),
            height: height.max(240),
        };
    }
    let scale = (640.0 / f64::from(width)).min(480.0 / f64::from(height));
    let scaled_w = (((f64::from(width) * scale).round() as u32) & !1).max(2);
    let scaled_h = (((f64::from(height) * scale).round() as u32) & !1).max(2);
    CameraResolution {
        width: scaled_w,
        height: scaled_h,
    }
}

/// Even-aligned pre-crop resolution in the sensor's native orientation for the live viewfinder, clamped inside
/// `VIEWFINDER_MAX_SOURCE_W x VIEWFINDER_MAX_SOURCE_H` (`1280x960`) while preserving aspect ratio.
/// At 1.0x zoom this equals `preview_scale` (e.g. 640x360); at 1.5x it is `960x540`; at >=2.0x it caps at `1280x720`
/// so a single zero-copy `videocrop` zooms cleanly without a second `videoscale` or 4K SoftISP debayering.
fn preview_source_resolution(
    preview_scale: CameraResolution,
    zoom_tenths: u16,
) -> CameraResolution {
    if zoom_tenths <= 10 {
        return preview_scale;
    }
    let zoom = f64::from(zoom_tenths) / 10.0;
    let raw_w = f64::from(preview_scale.width) * zoom;
    let raw_h = f64::from(preview_scale.height) * zoom;
    let clamp = (f64::from(VIEWFINDER_MAX_SOURCE_W) / raw_w)
        .min(f64::from(VIEWFINDER_MAX_SOURCE_H) / raw_h)
        .min(1.0);
    let pre_w =
        (((raw_w * clamp).round() as u32) & !1).clamp(preview_scale.width, VIEWFINDER_MAX_SOURCE_W);
    let pre_h = (((raw_h * clamp).round() as u32) & !1)
        .clamp(preview_scale.height, VIEWFINDER_MAX_SOURCE_H);
    CameraResolution {
        width: pre_w,
        height: pre_h,
    }
}

/// Actual even-aligned post-crop, pre-rotation resolution emitted by the single-scaler viewfinder after
/// `videocrop`. Equals `source_res` at `<= 1.0x` zoom; when `source_res` was clamped at `1280x960` for high zoom
/// (e.g. `3.0x`), this reflects the true reduced post-crop dimensions (`426x320` for 4:3, `426x240` for 16:9).
fn preview_cropped_resolution(source_res: CameraResolution, zoom_tenths: u16) -> CameraResolution {
    if zoom_tenths <= 10 {
        return source_res;
    }
    let zoom = f64::from(zoom_tenths) / 10.0;
    let cropped_w =
        (((f64::from(source_res.width) / zoom).round() as u32) & !1).clamp(2, source_res.width);
    let cropped_h =
        (((f64::from(source_res.height) / zoom).round() as u32) & !1).clamp(2, source_res.height);
    CameraResolution {
        width: cropped_w,
        height: cropped_h,
    }
}

fn write_photo_atomic(output_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let Some(parent) = output_path.parent() else {
        return std::fs::write(output_path, bytes);
    };
    let name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("photo.jpg");
    let tmp = parent.join(format!(".tmp-{}-{name}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, output_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Swap width and height for a sensor mounted at 90 or 270 degrees so the output stays portrait after `videoflip`
/// instead of being stretched sideways into a landscape box.
fn oriented_resolution(rotation_degrees: u16, resolution: CameraResolution) -> CameraResolution {
    if rotation_degrees % 180 == 90 {
        CameraResolution {
            width: resolution.height,
            height: resolution.width,
        }
    } else {
        resolution
    }
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn videoflip_args(rotation_degrees: u16) -> Vec<String> {
    // `api.libcamera.rotation` (V4L2_CID_CAMERA_SENSOR_ROTATION) is the counter-clockwise
    // correction in degrees needed to bring captured images upright: 90° CCW -> counterclockwise,
    // 270° CCW (= 90° CW) -> clockwise.
    match rotation_degrees % 360 {
        90 => vec![
            "!".into(),
            "videoflip".into(),
            "method=counterclockwise".into(),
        ],
        180 => vec!["!".into(), "videoflip".into(), "method=rotate-180".into()],
        270 => vec!["!".into(), "videoflip".into(), "method=clockwise".into()],
        _ => Vec::new(),
    }
}

fn build_preview_transform_args(
    rotation_degrees: u16,
    plan: ViewfinderPlan,
    colour: &SensorColourProfile,
) -> Vec<String> {
    let aspect_gcd = gcd_u32(plan.source_res.width.max(1), plan.source_res.height.max(1));
    let aspect_w = plan.source_res.width.max(1) / aspect_gcd;
    let aspect_h = plan.source_res.height.max(1) / aspect_gcd;
    // Live viewfinder scales and crops BEFORE `videoconvert` (`n-threads=1`) so fixed-mode SoftISP sensors
    // that output 4-9 MP `RGBA` frames (e.g. OnePlus 6 `imx376` 2560x1600, `imx371` 4096x2160) only convert
    // the small `<= 640x360` post-scale frame instead of millions of raw pixels every frame.
    let mut args = vec![
        "!".into(),
        "aspectratiocrop".into(),
        format!("aspect-ratio={aspect_w}/{aspect_h}"),
        "!".into(),
        "videoscale".into(),
        "method=1".into(),
        format!("n-threads={VIEWFINDER_SCALE_THREADS}"),
        "!".into(),
        format!(
            "video/x-raw,width={},height={}",
            plan.source_res.width, plan.source_res.height
        ),
    ];
    let diff_w = plan.source_res.width.saturating_sub(plan.cropped_res.width);
    let diff_h = plan
        .source_res
        .height
        .saturating_sub(plan.cropped_res.height);
    if diff_w > 0 || diff_h > 0 {
        let crop_left = diff_w / 2;
        let crop_right = diff_w - crop_left;
        let crop_top = diff_h / 2;
        let crop_bottom = diff_h - crop_top;
        args.extend([
            "!".into(),
            "videocrop".into(),
            format!("left={crop_left}"),
            format!("right={crop_right}"),
            format!("top={crop_top}"),
            format!("bottom={crop_bottom}"),
        ]);
    }
    args.extend([
        "!".into(),
        "videoconvert".into(),
        format!("n-threads={VIEWFINDER_CONVERT_THREADS}"),
    ]);
    args.extend(colour.transform_elements());
    args.extend(videoflip_args(rotation_degrees));
    args
}

fn build_base_transform_args(
    rotation_degrees: u16,
    output_resolution: CameraResolution,
    zoom_tenths: u16,
    colour: &SensorColourProfile,
) -> Vec<String> {
    // Crop and scale in the sensor's native orientation first, then rotate the small output frame:
    // rotating a 4096x2160 frame before scaling adds ~600 ms per capture on the OnePlus 6.
    let scale_res = oriented_resolution(rotation_degrees, output_resolution);
    let aspect_gcd = gcd_u32(scale_res.width.max(1), scale_res.height.max(1));
    let aspect_w = scale_res.width.max(1) / aspect_gcd;
    let aspect_h = scale_res.height.max(1) / aspect_gcd;
    // Lanczos (`method=3`) averages out libcamera 0.4.0's 2-pixel Bayer checker pattern on one-shot still photos
    // (default bilinear turns it into moire stripes; measured on imx371: neighbour-diff 0.79 vs 29.06 for 4-tap).
    let mut args = vec![
        "!".into(),
        "videoconvert".into(),
        format!("n-threads={CAPTURE_TRANSFORM_THREADS}"),
        "!".into(),
        "aspectratiocrop".into(),
        format!("aspect-ratio={aspect_w}/{aspect_h}"),
        "!".into(),
        "videoscale".into(),
        "method=3".into(),
        format!("n-threads={CAPTURE_TRANSFORM_THREADS}"),
        "!".into(),
        format!(
            "video/x-raw,width={},height={}",
            scale_res.width, scale_res.height
        ),
    ];
    if zoom_tenths > 10 {
        let zoom = f64::from(zoom_tenths) / 10.0;
        let crop_x = ((f64::from(scale_res.width) * (1.0 - 1.0 / zoom)) / 2.0) as u32;
        let crop_y = ((f64::from(scale_res.height) * (1.0 - 1.0 / zoom)) / 2.0) as u32;
        // The Bayer checker pattern is already removed by the Lanczos downscale above, so the small digital-zoom
        // upscale uses fast bilinear (`method=1`) instead of paying for a second 8-tap Lanczos pass.
        args.extend([
            "!".into(),
            "videocrop".into(),
            format!("left={crop_x}"),
            format!("right={crop_x}"),
            format!("top={crop_y}"),
            format!("bottom={crop_y}"),
            "!".into(),
            "videoscale".into(),
            "method=1".into(),
            format!("n-threads={CAPTURE_TRANSFORM_THREADS}"),
            "!".into(),
            format!(
                "video/x-raw,width={},height={}",
                scale_res.width, scale_res.height
            ),
        ]);
    }
    args.extend(colour.transform_elements());
    args
}

fn build_transform_args(
    rotation_degrees: u16,
    output_resolution: CameraResolution,
    zoom_tenths: u16,
    colour: &SensorColourProfile,
) -> Vec<String> {
    let mut args =
        build_base_transform_args(rotation_degrees, output_resolution, zoom_tenths, colour);
    args.extend(videoflip_args(rotation_degrees));
    args
}

/// A libcamera camera name that can go into a GStreamer pipeline description as it is: device-tree paths
/// (`/base/soc@0/cci@ac4a000/i2c-bus@1/camera@10`) and USB ids qualify. A name with a space, a quote, a backslash (ACPI
/// paths), a `!`, a control character or nothing at all would change the pipeline `gst-launch-1.0` parses, so such a
/// camera keeps using PipeWire.
pub fn is_plain_libcamera_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/@._:+-".contains(c))
}

/// A capture that failed, as the person reads it: one plain sentence. What the tool said goes to the log only.
pub fn capture_failure(
    what: &str,
    node: &LinuxCameraNode,
    detail: &str,
    stalled: bool,
) -> DaemonError {
    super::log_warn(
        "Camera capture failed",
        serde_json::json!({
            "what": what,
            "camera": node.device.id,
            "name": node.device.name,
            "stalled": stalled,
            "detail": detail,
        }),
    );
    let side = match node.device.facing {
        CameraFacing::Back => "back camera",
        CameraFacing::Front => "front camera",
        CameraFacing::External => "camera",
    };
    let message = if stalled {
        format!("The {side} did not respond. Try again, or pick another camera in Settings.")
    } else if what == "video" {
        "The camera could not record the video. Try again.".to_owned()
    } else {
        "The camera could not take the picture. Try again.".to_owned()
    };
    DaemonError::MachineRequest {
        code: "camera_capture_failed".into(),
        message,
    }
}

/// The camera list without a sensor that stalled lately, as long as another camera of its side is left. The
/// controller then picks the next camera of that side by itself, so one hung sensor never owns the viewfinder.
pub fn drop_stalled(
    nodes: Vec<LinuxCameraNode>,
    stalled: &HashMap<String, Instant>,
    now: Instant,
) -> Vec<LinuxCameraNode> {
    let is_stalled = |node: &LinuxCameraNode| {
        stalled
            .get(&node.device.id)
            .is_some_and(|at| now.saturating_duration_since(*at) < SENSOR_STALL_MEMORY)
    };
    let keep: Vec<bool> = nodes
        .iter()
        .map(|node| {
            !is_stalled(node)
                || !nodes
                    .iter()
                    .any(|other| other.device.facing == node.device.facing && !is_stalled(other))
        })
        .collect();
    nodes
        .into_iter()
        .zip(keep)
        .filter_map(|(node, keep)| keep.then_some(node))
        .collect()
}

/// Interrupt the tool and give it a moment to close its camera stream: a capture that is killed outright leaves
/// PipeWire stopping the camera with requests still queued, which libcamera 0.4.0 asserts on (PipeWire aborts).
pub fn stop_gracefully(child: &mut std::process::Child) {
    use crate::runtime::bounded_process::BoundedChildExt;
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            if pid > 1 {
                // SAFETY: `try_wait()` just confirmed this child has not exited or been reaped yet.
                unsafe { libc::kill(pid, libc::SIGINT) };
                let started = Instant::now();
                let until = started + STOP_GRACE;
                while Instant::now() < until {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    let poll = if started.elapsed() < Duration::from_millis(200) {
                        Duration::from_millis(5)
                    } else {
                        Duration::from_millis(25)
                    };
                    std::thread::sleep(poll);
                }
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.bounded_wait();
}

pub fn run_command_bounded(
    mut cmd: Command,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use crate::runtime::bounded_process::BoundedChildExt;
    use std::io::Read;

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Could not start camera tool: {error}"))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    // Drain stdout and stderr concurrently so commands whose output exceeds the OS pipe
    // capacity (e.g. PipeWire `pw-dump` JSON or verbose GStreamer logs) never deadlock waiting
    // for the parent to read before exiting.
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    stop_gracefully(&mut child);
                    break Err(TIMED_OUT.to_string());
                }
                let poll = if started.elapsed() < Duration::from_millis(200) {
                    Duration::from_millis(5)
                } else {
                    Duration::from_millis(25)
                };
                std::thread::sleep(poll);
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.bounded_wait();
                break Err(format!("Could not monitor camera tool: {error}"));
            }
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    status.map(|status| std::process::Output {
        status,
        stdout,
        stderr,
    })
}
