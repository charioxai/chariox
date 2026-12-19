//! Deterministic virtual camera backend for unit tests and headless b3 live drills
//! (`CHARIOX_CAMERA_MOCK=1`). Renders valid PNG frames whose visual scene reflects
//! lens facing (back vs front), digital zoom, flash illumination, and frame counter.
use super::camera::{CameraBackend, CaptureOutput};
use crate::error::DaemonError;
use crate::local::{CameraDevice, CameraFacing, CameraFlashMode, CameraResolution};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

pub(crate) struct VirtualCameraBackend {
    frame_seq: AtomicU64,
    torch_on: AtomicBool,
}

impl VirtualCameraBackend {
    pub(crate) fn new() -> Self {
        Self {
            frame_seq: AtomicU64::new(1),
            torch_on: AtomicBool::new(false),
        }
    }
}

impl CameraBackend for VirtualCameraBackend {
    fn service_name(&self) -> &'static str {
        "PipeWire / libcamera (virtual)"
    }

    fn discover_cameras(&self) -> Result<Vec<CameraDevice>, DaemonError> {
        Ok(vec![
            CameraDevice {
                id: "back-main".into(),
                name: "Back Camera".into(),
                facing: CameraFacing::Back,
                resolutions: vec![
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
                    CameraResolution {
                        width: 4096,
                        height: 2160,
                    },
                ],
                has_flash: true,
                min_zoom_tenths: 10,
                max_zoom_tenths: 40,
                rotation_degrees: 90,
            },
            CameraDevice {
                id: "front-main".into(),
                name: "Front Camera".into(),
                facing: CameraFacing::Front,
                resolutions: vec![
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
                ],
                has_flash: false,
                min_zoom_tenths: 10,
                max_zoom_tenths: 20,
                rotation_degrees: 90,
            },
        ])
    }

    fn set_torch(&self, enabled: bool) -> Result<(), DaemonError> {
        self.torch_on.store(enabled, Ordering::SeqCst);
        Ok(())
    }

    fn preview_frame(
        &self,
        camera: &CameraDevice,
        resolution: CameraResolution,
        zoom_tenths: u16,
        flash: CameraFlashMode,
    ) -> Result<CaptureOutput, DaemonError> {
        // Cap live preview raster dimensions for crisp, low-latency viewfinder frames.
        let (w, h) = preview_dimensions(resolution);
        let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed);
        let bytes = Arc::new(render_scene_png(
            w,
            h,
            camera.facing,
            zoom_tenths,
            flash,
            seq,
        )?);
        let size_bytes = bytes.len() as u64;
        Ok(CaptureOutput {
            bytes,
            size_bytes,
            mime_type: "image/png".into(),
            width: w,
            height: h,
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
        // Keep synthetic still PNGs fast to encode while preserving requested aspect ratio.
        let (w, h) = still_dimensions(resolution);
        let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed);
        let bytes = render_scene_png(w, h, camera.facing, zoom_tenths, flash, seq)?;
        std::fs::write(output_path, &bytes).map_err(|error| DaemonError::MachineRequest {
            code: "camera_capture_failed".into(),
            message: format!("Could not save photo: {error}"),
        })?;
        let size_bytes = bytes.len() as u64;
        Ok(CaptureOutput {
            bytes: Arc::new(bytes),
            size_bytes,
            mime_type: "image/png".into(),
            width: resolution.width,
            height: resolution.height,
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
        let _ = (camera, zoom_tenths, flash);
        let duration_ms = u64::from(duration_seconds) * 1000;
        let bytes = minimal_mp4_bytes(resolution.width, resolution.height, duration_seconds);
        std::fs::write(output_path, &bytes).map_err(|error| DaemonError::MachineRequest {
            code: "camera_capture_failed".into(),
            message: format!("Could not save video: {error}"),
        })?;
        let size_bytes = bytes.len() as u64;
        Ok(CaptureOutput {
            bytes: Arc::new(bytes),
            size_bytes,
            mime_type: "video/mp4".into(),
            width: resolution.width,
            height: resolution.height,
            duration_ms: Some(duration_ms),
        })
    }
}

fn preview_dimensions(res: CameraResolution) -> (u32, u32) {
    let max_w = 480u32;
    if res.width <= max_w {
        return (res.width.max(160), res.height.max(120));
    }
    let h = ((u64::from(res.height) * u64::from(max_w)) / u64::from(res.width.max(1))) as u32;
    (max_w, h.max(120))
}

fn still_dimensions(res: CameraResolution) -> (u32, u32) {
    let max_w = 640u32;
    if res.width <= max_w {
        return (res.width.max(160), res.height.max(120));
    }
    let h = ((u64::from(res.height) * u64::from(max_w)) / u64::from(res.width.max(1))) as u32;
    (max_w, h.max(120))
}

fn render_scene_png(
    width: u32,
    height: u32,
    facing: CameraFacing,
    zoom_tenths: u16,
    flash: CameraFlashMode,
    seq: u64,
) -> Result<Vec<u8>, DaemonError> {
    let w = width as usize;
    let h = height as usize;
    let mut rgb = vec![0u8; w * h * 3];
    let zoom = (f32::from(zoom_tenths.max(10)) / 10.0).clamp(1.0, 4.0);
    let flash_boost: f32 = match flash {
        CameraFlashMode::On | CameraFlashMode::Torch => 36.0,
        CameraFlashMode::Auto => 10.0,
        CameraFlashMode::Off => 0.0,
    };
    let shimmer = ((seq % 12) as f32 - 6.0) * 1.5;
    let cx = 0.5f32;
    let cy = 0.5f32;

    for y in 0..h {
        let ny = (y as f32 / h.max(1) as f32 - cy) / zoom + cy;
        for x in 0..w {
            let nx = (x as f32 / w.max(1) as f32 - cx) / zoom + cx;
            let (mut r, mut g, mut b) = match facing {
                CameraFacing::Back => {
                    // Warm golden-hour coastal horizon + soft architectural silhouette.
                    if ny < 0.56 {
                        let t = (ny / 0.56).clamp(0.0, 1.0);
                        let sun_dx = nx - 0.68;
                        let sun_dy = (ny - 0.34) * 1.4;
                        let sun_d = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt();
                        let glow = (1.0 - (sun_d * 4.5).min(1.0)).powi(2);
                        let r = 46.0 + 185.0 * t + 70.0 * glow;
                        let g = 86.0 + 110.0 * t + 55.0 * glow;
                        let b = 152.0 - 20.0 * t + 30.0 * glow;
                        (r, g, b)
                    } else {
                        let t = ((ny - 0.56) / 0.44).clamp(0.0, 1.0);
                        // Distant mountain ridge.
                        let ridge =
                            0.56 + 0.06 * ((nx * 7.5).sin() * 0.5 + 0.5) + 0.03 * (nx * 17.0).cos();
                        if ny < ridge {
                            (34.0 + 12.0 * t, 46.0 + 14.0 * t, 66.0 + 18.0 * t)
                        } else {
                            let wave = ((nx * 24.0 + seq as f32 * 0.4).sin() * 4.0) * (1.0 - t);
                            (
                                28.0 + 48.0 * (1.0 - t) + wave,
                                56.0 + 54.0 * (1.0 - t) + wave,
                                84.0 + 42.0 * (1.0 - t),
                            )
                        }
                    }
                }
                CameraFacing::Front | CameraFacing::External => {
                    // Cool studio backdrop + centered portrait silhouette.
                    let dx = nx - 0.5;
                    let dy = ny - 0.42;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let bg_r = 34.0 + 56.0 * (1.0 - dist.min(1.0));
                    let bg_g = 54.0 + 78.0 * (1.0 - dist.min(1.0));
                    let bg_b = 92.0 + 96.0 * (1.0 - dist.min(1.0));
                    let head = ((nx - 0.5) / 0.13).powi(2) + ((ny - 0.37) / 0.17).powi(2) < 1.0;
                    let shoulders = ny > 0.54
                        && ((nx - 0.5) / 0.30).powi(2) + ((ny - 0.92) / 0.40).powi(2) < 1.0;
                    if head || shoulders {
                        (bg_r * 0.42 + 26.0, bg_g * 0.46 + 32.0, bg_b * 0.52 + 44.0)
                    } else {
                        (bg_r, bg_g, bg_b)
                    }
                }
            };

            // Subtle optical vignette + flash illumination.
            let vx = (x as f32 / w.max(1) as f32) - 0.5;
            let vy = (y as f32 / h.max(1) as f32) - 0.5;
            let vig = (1.0 - (vx * vx + vy * vy) * 0.7).clamp(0.55, 1.0);
            let center_flash = flash_boost * (1.0 - (vx * vx + vy * vy).sqrt()).max(0.2);
            r = (r * vig + center_flash + shimmer).clamp(0.0, 255.0);
            g = (g * vig + center_flash + shimmer * 0.5).clamp(0.0, 255.0);
            b = (b * vig + center_flash * 0.85).clamp(0.0, 255.0);

            let idx = (y * w + x) * 3;
            rgb[idx] = r as u8;
            rgb[idx + 1] = g as u8;
            rgb[idx + 2] = b as u8;
        }
    }

    let mut out = Vec::with_capacity(w * h);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|error| DaemonError::MachineRequest {
                code: "camera_capture_failed".into(),
                message: format!("Could not encode camera frame header: {error}"),
            })?;
        writer
            .write_image_data(&rgb)
            .map_err(|error| DaemonError::MachineRequest {
                code: "camera_capture_failed".into(),
                message: format!("Could not encode camera frame: {error}"),
            })?;
    }
    Ok(out)
}

/// Produces a structurally valid ISO Base Media (MP4 `ftyp` + `moov` + `mdat`) container
/// for headless virtual video capture drills and tests.
fn minimal_mp4_bytes(width: u32, height: u32, duration_seconds: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    // ftyp box (isom / mp42)
    let ftyp: &[u8] = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp42";
    out.extend_from_slice(ftyp);

    // mvhd box inside moov carrying real duration in 1000-tick timescale
    let timescale: u32 = 1000;
    let duration_ticks: u32 = u32::from(duration_seconds) * timescale;
    let mut mvhd = Vec::with_capacity(108);
    mvhd.extend_from_slice(&108u32.to_be_bytes());
    mvhd.extend_from_slice(b"mvhd");
    mvhd.extend_from_slice(&[0u8; 4]); // version 0 + flags
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // creation time
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // modification time
    mvhd.extend_from_slice(&timescale.to_be_bytes());
    mvhd.extend_from_slice(&duration_ticks.to_be_bytes());
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd.extend_from_slice(&[0u8; 10]); // reserved
                                        // identity matrix (36 bytes)
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd.extend_from_slice(&v.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0u8; 24]); // pre_defined
    mvhd.extend_from_slice(&2u32.to_be_bytes()); // next_track_ID

    let moov_size = (8 + mvhd.len()) as u32;
    out.extend_from_slice(&moov_size.to_be_bytes());
    out.extend_from_slice(b"moov");
    out.extend_from_slice(&mvhd);

    // mdat box carrying metadata payload (width/height/duration)
    let payload = format!("chariox-camera-clip:{width}x{height}:{duration_seconds}s");
    let mdat_size = (8 + payload.len()) as u32;
    out.extend_from_slice(&mdat_size.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(payload.as_bytes());
    out
}
