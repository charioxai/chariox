//! Size-bounded media preview & thumbnail generation for the Camera App (`device.camera` broker).
//! App tool outputs are validated against `app_catalog::MAX_CALL_BYTES` (512 KiB JSON), so raw full-resolution
//! JPEGs (~400 KB–2 MB -> ~530 KB–2.7 MB base64) fail `camera_read_media` with `CatalogError::Limit`.
//! Transcoding oversized JPEGs and album thumbnails through GStreamer (`fdsrc fd=0 ! jpegparse ! jpegdec ! ...`)
//! keeps every App media response safely under 512 KiB without temp files or filename-in-pipeline injection risk.
use super::camera_linux::run_command_bounded;
use crate::error::DaemonError;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Maximum raw image bytes returned over the App broker channel.
/// Base64 expands by 4/3 (350,000 B -> 466,668 B), leaving >56 KiB of JSON headroom under
/// `chariox_app_runtime::app_catalog::MAX_CALL_BYTES` (512 KiB = 524,288 B).
pub(crate) const MAX_APP_MEDIA_RAW_BYTES: usize = 350_000;

/// Default maximum edge length (px) for album grid thumbnails (~15–25 KB JPEG).
pub(crate) const DEFAULT_THUMBNAIL_MAX_DIM: u32 = 360;

const MIN_PREVIEW_DIM: u32 = 64;
const MAX_PREVIEW_DIM: u32 = 1600;
const TRANSCODE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn clamp_max_dimension(max_dimension: Option<u32>) -> u32 {
    max_dimension
        .unwrap_or(DEFAULT_THUMBNAIL_MAX_DIM)
        .clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM)
}

/// Parse `(width, height)` from a JPEG byte stream's SOF header (ITU-T T.81).
pub(crate) fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < bytes.len() {
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        while i + 1 < bytes.len() && bytes[i] == 0xFF && bytes[i + 1] == 0xFF {
            i += 1;
        }
        if i + 1 >= bytes.len() {
            return None;
        }
        let marker = bytes[i + 1];
        match marker {
            // Standalone markers with no length field.
            0x00 | 0x01 | 0xD0..=0xD8 => {
                i += 2;
            }
            // Start of Scan or End of Image: no SOF header follows.
            0xD9 | 0xDA => return None,
            // Start of Frame (baseline, extended, progressive, lossless).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                if i + 9 > bytes.len() {
                    return None;
                }
                let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
                if seg_len < 7 {
                    return None;
                }
                let height = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                let width = u32::from(u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]));
                return (width > 0 && height > 0).then_some((width, height));
            }
            _ => {
                if i + 4 > bytes.len() {
                    return None;
                }
                let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
                if seg_len < 2 || i + 2 + seg_len > bytes.len() {
                    return None;
                }
                i += 2 + seg_len;
            }
        }
    }
    None
}

/// Compute aspect-preserving even `(width, height)` fitting within `max_dim` without upscaling.
pub(crate) fn fit_dimensions(src_w: u32, src_h: u32, max_dim: u32) -> (u32, u32) {
    let clamped_max = max_dim.clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM);
    if src_w == 0 || src_h == 0 {
        let even = (clamped_max & !1).max(2);
        return (even, even);
    }
    let longest = src_w.max(src_h);
    if longest <= clamped_max {
        return ((src_w & !1).max(2), (src_h & !1).max(2));
    }
    let scale = f64::from(clamped_max) / f64::from(longest);
    let w = (((f64::from(src_w) * scale).round() as u32) & !1).max(2);
    let h = (((f64::from(src_h) * scale).round() as u32) & !1).max(2);
    (w, h)
}

/// Produce a JPEG preview for `path` that fits within `max_dim` and `MAX_APP_MEDIA_RAW_BYTES`.
/// Returns `(bytes, mime_type)` — fast-pathing untouched original bytes when already within both limits.
pub(crate) fn load_bounded_media_preview(
    path: &Path,
    mime_type: &str,
    hint_width: u32,
    hint_height: u32,
    max_dim: u32,
    tool_path: Option<&OsStr>,
) -> Result<(Vec<u8>, String), DaemonError> {
    let raw = std::fs::read(path).map_err(|error| DaemonError::MachineRequest {
        code: "camera_media_unreadable".into(),
        message: format!("Could not read media file: {error}"),
    })?;
    let is_jpeg =
        matches!(mime_type, "image/jpeg") || (raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xD8);
    let is_png = matches!(mime_type, "image/png") || raw.starts_with(b"\x89PNG\r\n\x1a\n");

    if !is_jpeg && !is_png {
        if raw.len() <= MAX_APP_MEDIA_RAW_BYTES {
            return Ok((raw, mime_type.to_owned()));
        }
        return Err(DaemonError::MachineRequest {
            code: "camera_media_too_large".into(),
            message: "That media file is too large to inline; open it from Files.".into(),
        });
    }

    let (src_w, src_h) = if is_jpeg {
        jpeg_dimensions(&raw).unwrap_or((hint_width, hint_height))
    } else {
        (hint_width, hint_height)
    };
    let already_fits_dim = src_w > 0 && src_h > 0 && src_w.max(src_h) <= max_dim;
    if raw.len() <= MAX_APP_MEDIA_RAW_BYTES && (already_fits_dim || is_png) {
        return Ok((raw, mime_type.to_owned()));
    }

    let decoder = if is_jpeg { "jpegdec" } else { "pngdec" };
    let primary_qualities: &[u8] = if max_dim <= 480 {
        &[75, 60, 45]
    } else {
        &[78, 65, 52]
    };
    let (primary_w, primary_h) = fit_dimensions(src_w, src_h, max_dim);
    let mut attempts: Vec<(u32, u32, u8)> = primary_qualities
        .iter()
        .map(|&q| (primary_w, primary_h, q))
        .collect();
    if max_dim > 480 {
        let fallback_dim = (max_dim / 2).clamp(320, 720);
        let (fb_w, fb_h) = fit_dimensions(src_w, src_h, fallback_dim);
        attempts.push((fb_w, fb_h, 60));
        attempts.push((fb_w, fb_h, 45));
    }

    let mut last_error: Option<String> = None;
    for (w, h, q) in attempts {
        match run_gst_transcode(path, decoder, is_jpeg, w, h, q, tool_path) {
            Ok(encoded) if encoded.len() <= MAX_APP_MEDIA_RAW_BYTES => {
                return Ok((encoded, "image/jpeg".into()));
            }
            Ok(encoded) => {
                last_error = Some(format!(
                    "encoded preview still exceeded size budget ({} bytes at {w}x{h} q={q})",
                    encoded.len()
                ));
            }
            Err(detail) => {
                last_error = Some(detail);
                // If gst-launch-1.0 itself is unavailable, no retry at a lower quality will succeed.
                if raw.len() <= MAX_APP_MEDIA_RAW_BYTES {
                    return Ok((raw, mime_type.to_owned()));
                }
                break;
            }
        }
    }

    // If transcoding failed on an already-small file, return the original rather than breaking the album.
    if raw.len() <= MAX_APP_MEDIA_RAW_BYTES {
        return Ok((raw, mime_type.to_owned()));
    }

    super::log_warn(
        "Camera media preview transcode failed",
        serde_json::json!({
            "path": path.display().to_string(),
            "raw_bytes": raw.len(),
            "max_dim": max_dim,
            "detail": last_error.unwrap_or_else(|| "unknown error".into()),
        }),
    );
    Err(DaemonError::MachineRequest {
        code: "camera_media_too_large".into(),
        message: "That photo could not be scaled for preview; open it from Files.".into(),
    })
}

fn run_gst_transcode(
    path: &Path,
    decoder: &str,
    use_jpegparse: bool,
    width: u32,
    height: u32,
    quality: u8,
    tool_path: Option<&OsStr>,
) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open failed: {e}"))?;
    let mut cmd = Command::new("gst-launch-1.0");
    if let Some(p) = tool_path {
        cmd.env("PATH", p);
    }
    cmd.stdin(Stdio::from(file));
    let mut args = vec!["-q".to_owned(), "fdsrc".into(), "fd=0".into()];
    if use_jpegparse {
        args.extend(["!".into(), "jpegparse".into()]);
    }
    args.extend([
        "!".into(),
        decoder.into(),
        "!".into(),
        "videoconvert".into(),
        "!".into(),
        "videoscale".into(),
        "!".into(),
        format!("video/x-raw,width={width},height={height}"),
        "!".into(),
        "jpegenc".into(),
        format!("quality={quality}"),
        "!".into(),
        "fdsink".into(),
        "fd=1".into(),
    ]);
    cmd.args(&args);
    let out = run_command_bounded(cmd, TRANSCODE_TIMEOUT)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("gst-launch-1.0 exited non-zero: {}", stderr.trim()));
    }
    let bytes = out.stdout;
    if bytes.len() < 4
        || bytes[0] != 0xFF
        || bytes[1] != 0xD8
        || bytes[bytes.len() - 2] != 0xFF
        || bytes[bytes.len() - 1] != 0xD9
    {
        return Err("transcoded output was not a complete JPEG".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_jpeg_with_sof0(width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8]; // SOI
        out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00]); // APP0
                                                                      // SOF0: len=11, precision=8, height, width, 1 component
        out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        out.extend_from_slice(&[0xFF, 0xD9]); // EOI
        out
    }

    #[test]
    fn parses_jpeg_sof0_dimensions_and_computes_even_aspect_fit() {
        let jpg = minimal_jpeg_with_sof0(720, 1280);
        assert_eq!(jpeg_dimensions(&jpg), Some((720, 1280)));
        assert_eq!(fit_dimensions(720, 1280, 360), (202, 360));
        assert_eq!(fit_dimensions(720, 1280, 1280), (720, 1280));
        assert_eq!(fit_dimensions(1920, 1080, 360), (360, 202));
        // Never upscales small images.
        assert_eq!(fit_dimensions(320, 240, 1280), (320, 240));
    }
}
