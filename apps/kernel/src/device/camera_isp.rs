//! Real-time pure-Rust ISP and baseline 4:2:0 JPEG encoder for OnePlus 6 (`sdm845`) Linux cameras
//! (`imx371` front 4-cell Quad-Bayer and `imx376` rear 2x2 binned Bayer) running under `libcamera 0.4.0`.
//!
//! Design for low CPU & thermal headroom on OnePlus 6:
//! - Live viewfinder frames are direct stride-sampled from the native raw `RGB24` stream straight into
//!   preview resolution (at most `360x640` / `640x360`, zero intermediate full-sensor buffer), followed by
//!   LUT-driven linear grey-world AWB, Sony IMX 3x3 sRGB CCM, adaptive indoor exposure lift, filmic sRGB
//!   LUT, and baseline 4:2:0 JPEG (~3-4 ms/frame single-threaded, far cooler than 4-thread GStreamer Lanczos).
//! - Full-resolution (`720x1280` / `1080p`) ISP + JPEG encoding runs strictly on shutter tap (ZSL from the
//!   latest raw frame or cold still capture), never on every viewfinder frame.
use std::sync::OnceLock;

/// Raw sensor layout delivered by `libcamerasrc` on stdout (`video/x-raw,format=RGB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawSensorMode {
    /// OnePlus 6 front `imx371` (`4096x2160` RGB from `libcamera 0.4.0` SoftISP over un-binned 4-cell Quad-Bayer).
    QuadBayerSoftIsp,
    /// OnePlus 6 rear `imx376` (`2560x1600` RGB from 2x2 hardware-binned standard `RGGB` Bayer).
    StandardRgb,
}

/// Complete configuration for transforming a native raw RGB sensor frame into a colour-corrected JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IspPipelineConfig {
    pub(crate) src_width: u32,
    pub(crate) src_height: u32,
    /// Lightweight viewfinder output size (capped to <=640 px long edge for low CPU/heat and >=15 fps).
    pub(crate) preview_width: u32,
    pub(crate) preview_height: u32,
    /// Full-resolution still capture size, encoded strictly on shutter tap (ZSL or cold still).
    pub(crate) photo_width: u32,
    pub(crate) photo_height: u32,
    pub(crate) rotation_degrees: u16,
    pub(crate) zoom_tenths: u16,
    pub(crate) preview_jpeg_quality: u8,
    pub(crate) photo_jpeg_quality: u8,
    pub(crate) mode: RawSensorMode,
}

impl IspPipelineConfig {
    pub(crate) fn raw_frame_bytes(&self) -> usize {
        (self.src_width as usize)
            .saturating_mul(self.src_height as usize)
            .saturating_mul(3)
    }
}

/// Cap viewfinder preview dimensions to <= 640 px on the long edge (even, preserving exact aspect ratio)
/// so per-frame viewfinder ISP + JPEG runs on 4x fewer pixels than 720p while shutter keeps full resolution.
pub(crate) fn preview_isp_dimensions(width: u32, height: u32) -> (u32, u32) {
    let w = width.max(2);
    let h = height.max(2);
    let long_edge = w.max(h);
    if long_edge <= 640 {
        return ((w & !1).max(2), (h & !1).max(2));
    }
    let scale = 640.0 / f64::from(long_edge);
    let pw = (((f64::from(w) * scale).round() as u32) & !1).max(2);
    let ph = (((f64::from(h) * scale).round() as u32) & !1).max(2);
    (pw, ph)
}

/// Per-session EMA state keeping AWB gains and adaptive indoor exposure smooth across viewfinder frames.
#[derive(Debug, Clone, Default)]
pub(crate) struct IspTemporalState {
    initialized: bool,
    gain_r: f32,
    gain_b: f32,
    exp_gain: f32,
}

impl IspTemporalState {
    fn smooth(&mut self, gain_r: f32, gain_b: f32, exp_gain: f32) -> (f32, f32, f32) {
        if !self.initialized {
            self.initialized = true;
            self.gain_r = gain_r;
            self.gain_b = gain_b;
            self.exp_gain = exp_gain;
        } else {
            const ALPHA: f32 = 0.25;
            self.gain_r += ALPHA * (gain_r - self.gain_r);
            self.gain_b += ALPHA * (gain_b - self.gain_b);
            self.exp_gain += ALPHA * (exp_gain - self.exp_gain);
        }
        (self.gain_r, self.gain_b, self.exp_gain)
    }
}

/// Process one raw `RGB24` frame directly into a colour-corrected sRGB buffer of `(out_width, out_height)`
/// with zero intermediate full-sensor allocations.
pub(crate) fn process_raw_rgb_frame_at(
    raw_rgb: &[u8],
    cfg: &IspPipelineConfig,
    out_width: u32,
    out_height: u32,
    state: &mut IspTemporalState,
    rgb_buf: &mut Vec<u8>,
) -> bool {
    if cfg.src_width == 0
        || cfg.src_height == 0
        || out_width == 0
        || out_height == 0
        || raw_rgb.len() < cfg.raw_frame_bytes()
    {
        return false;
    }
    match cfg.mode {
        RawSensorMode::QuadBayerSoftIsp => {
            if cfg.src_width < 4 || cfg.src_height < 4 {
                return false;
            }
            sample_quad_bayer_direct_into(
                raw_rgb,
                cfg.src_width as usize,
                cfg.src_height as usize,
                out_width as usize,
                out_height as usize,
                cfg.rotation_degrees,
                cfg.zoom_tenths,
                rgb_buf,
            );
        }
        RawSensorMode::StandardRgb => {
            sample_standard_rgb_direct_into(
                raw_rgb,
                cfg.src_width as usize,
                cfg.src_height as usize,
                out_width as usize,
                out_height as usize,
                cfg.rotation_degrees,
                cfg.zoom_tenths,
                rgb_buf,
            );
        }
    }
    apply_linear_colour_isp(rgb_buf, state);
    true
}

/// Fast lightweight viewfinder preview ISP + JPEG (`preview_width x preview_height`, reusing `rgb_buf`).
pub(crate) fn process_raw_rgb_preview_jpeg(
    raw_rgb: &[u8],
    cfg: &IspPipelineConfig,
    state: &mut IspTemporalState,
    rgb_buf: &mut Vec<u8>,
) -> Option<Vec<u8>> {
    if !process_raw_rgb_frame_at(
        raw_rgb,
        cfg,
        cfg.preview_width,
        cfg.preview_height,
        state,
        rgb_buf,
    ) {
        return None;
    }
    Some(encode_jpeg_420(
        rgb_buf,
        cfg.preview_width as usize,
        cfg.preview_height as usize,
        cfg.preview_jpeg_quality,
    ))
}

/// Full-resolution shutter ISP + JPEG (`photo_width x photo_height`, called strictly on shutter tap).
pub(crate) fn process_raw_rgb_photo_jpeg(
    raw_rgb: &[u8],
    cfg: &IspPipelineConfig,
    state: &mut IspTemporalState,
) -> Option<Vec<u8>> {
    let mut rgb_buf = Vec::new();
    if !process_raw_rgb_frame_at(
        raw_rgb,
        cfg,
        cfg.photo_width,
        cfg.photo_height,
        state,
        &mut rgb_buf,
    ) {
        return None;
    }
    Some(encode_jpeg_420(
        &rgb_buf,
        cfg.photo_width as usize,
        cfg.photo_height as usize,
        cfg.photo_jpeg_quality,
    ))
}

/// Compute aspect-preserving + digital-zoomed source crop box `(off_x, off_y, step_x, step_y)`.
fn compute_crop_steps(
    work_w: usize,
    work_h: usize,
    scale_w: usize,
    scale_h: usize,
    zoom_tenths: u16,
) -> (f32, f32, f32, f32) {
    let (base_cw, base_ch) = if work_w * scale_h > work_h * scale_w {
        (((work_h * scale_w) / scale_h).max(1) as f32, work_h as f32)
    } else {
        (work_w as f32, ((work_w * scale_h) / scale_w).max(1) as f32)
    };
    let zoom = f32::from(zoom_tenths.max(10)) / 10.0;
    let crop_w = (base_cw / zoom).max(1.0);
    let crop_h = (base_ch / zoom).max(1.0);
    let off_x = ((work_w as f32) - crop_w) * 0.5;
    let off_y = ((work_h as f32) - crop_h) * 0.5;
    (
        off_x,
        off_y,
        crop_w / (scale_w as f32),
        crop_h / (scale_h as f32),
    )
}

/// Direct single-pass stride-sampled Quad-Bayer 4x4 demosaic + crop + zoom + rotate straight into
/// `(out_w, out_h)` without allocating or touching unused Quad-Bayer cells.
///
/// In `libcamera 0.4.0` `debayer_cpu`, positions `(y % 2) != (x % 2)` pass straight through the sensor's
/// `G` LUT (byte offset `+1`) with zero cross-pixel interpolation. Within every 4x4 Quad-Bayer cell:
/// - `(0,1)` & `(1,0)` are pure physical Red photosites,
/// - `(0,3)`, `(1,2)`, `(2,1)`, `(3,0)` are pure physical Green photosites,
/// - `(2,3)` & `(3,2)` are pure physical Blue photosites.
#[allow(clippy::too_many_arguments)]
fn sample_quad_bayer_direct_into(
    raw_rgb: &[u8],
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
    rotation_degrees: u16,
    zoom_tenths: u16,
    out: &mut Vec<u8>,
) {
    let qw = src_w / 4;
    let qh = src_h / 4;
    let stride = src_w * 3;
    let rot = rotation_degrees % 360;
    let (scale_w, scale_h) = if rot == 90 || rot == 270 {
        (out_h, out_w)
    } else {
        (out_w, out_h)
    };
    let (off_x, off_y, step_x, step_y) = compute_crop_steps(qw, qh, scale_w, scale_h, zoom_tenths);
    let max_qx = qw - 1;
    let max_qy = qh - 1;
    let box_2x2 = step_x >= 1.4 && step_y >= 1.4 && qw >= 2 && qh >= 2;

    out.resize(out_w * out_h * 3, 0);
    // Iterate sequentially along sensor rows (sy_idx outer, sx_idx inner) so reads on the 26 MiB
    // raw buffer stay L1-cache-local instead of striding vertically by 12 KiB/pixel on 90/270 rotations.
    for sy_idx in 0..scale_h {
        let qy =
            ((off_y + (sy_idx as f32 + 0.5) * step_y) as isize).clamp(0, max_qy as isize) as usize;
        let r0 = (qy * 4) * stride;
        let r1 = r0 + stride;
        let r2 = r1 + stride;
        let r3 = r2 + stride;
        let qy1 = (qy + 1).min(max_qy);
        let b0 = (qy1 * 4) * stride;
        let b1 = b0 + stride;
        let b2 = b1 + stride;
        let b3 = b2 + stride;

        for sx_idx in 0..scale_w {
            let qx = ((off_x + (sx_idx as f32 + 0.5) * step_x) as isize).clamp(0, max_qx as isize)
                as usize;
            let x0 = qx * 12;
            let (red, green, blue) = if box_2x2 {
                let x1 = (qx + 1).min(max_qx) * 12;
                let red = (u16::from(raw_rgb[r0 + x0 + 4])
                    + u16::from(raw_rgb[r1 + x0 + 1])
                    + u16::from(raw_rgb[r0 + x1 + 4])
                    + u16::from(raw_rgb[r1 + x1 + 1])
                    + u16::from(raw_rgb[b0 + x0 + 4])
                    + u16::from(raw_rgb[b1 + x0 + 1])
                    + u16::from(raw_rgb[b0 + x1 + 4])
                    + u16::from(raw_rgb[b1 + x1 + 1])
                    + 4)
                    >> 3;
                let green = (u16::from(raw_rgb[r0 + x0 + 10])
                    + u16::from(raw_rgb[r1 + x0 + 7])
                    + u16::from(raw_rgb[r2 + x0 + 4])
                    + u16::from(raw_rgb[r3 + x0 + 1])
                    + u16::from(raw_rgb[r0 + x1 + 10])
                    + u16::from(raw_rgb[r1 + x1 + 7])
                    + u16::from(raw_rgb[b2 + x0 + 4])
                    + u16::from(raw_rgb[b3 + x0 + 1])
                    + 4)
                    >> 3;
                let blue = (u16::from(raw_rgb[r2 + x0 + 10])
                    + u16::from(raw_rgb[r3 + x0 + 7])
                    + u16::from(raw_rgb[r2 + x1 + 10])
                    + u16::from(raw_rgb[r3 + x1 + 7])
                    + u16::from(raw_rgb[b2 + x0 + 10])
                    + u16::from(raw_rgb[b3 + x0 + 7])
                    + u16::from(raw_rgb[b2 + x1 + 10])
                    + u16::from(raw_rgb[b3 + x1 + 7])
                    + 4)
                    >> 3;
                (red as u8, green as u8, blue as u8)
            } else {
                let red =
                    (u16::from(raw_rgb[r0 + x0 + 4]) + u16::from(raw_rgb[r1 + x0 + 1]) + 1) >> 1;
                let green = (u16::from(raw_rgb[r0 + x0 + 10])
                    + u16::from(raw_rgb[r1 + x0 + 7])
                    + u16::from(raw_rgb[r2 + x0 + 4])
                    + u16::from(raw_rgb[r3 + x0 + 1])
                    + 2)
                    >> 2;
                let blue =
                    (u16::from(raw_rgb[r2 + x0 + 10]) + u16::from(raw_rgb[r3 + x0 + 7]) + 1) >> 1;
                (red as u8, green as u8, blue as u8)
            };
            let (ox, oy) = match rot {
                90 => (sy_idx, scale_w - 1 - sx_idx),
                180 => (scale_w - 1 - sx_idx, scale_h - 1 - sy_idx),
                270 => (scale_h - 1 - sy_idx, sx_idx),
                _ => (sx_idx, sy_idx),
            };
            let dst = (oy * out_w + ox) * 3;
            out[dst] = red;
            out[dst + 1] = green;
            out[dst + 2] = blue;
        }
    }
}

/// Direct single-pass aspect-crop + digital-zoom + 2x2 box/bilinear resize + rotation for standard RGB.
#[allow(clippy::too_many_arguments)]
fn sample_standard_rgb_direct_into(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
    rotation_degrees: u16,
    zoom_tenths: u16,
    out: &mut Vec<u8>,
) {
    let rot = rotation_degrees % 360;
    let (scale_w, scale_h) = if rot == 90 || rot == 270 {
        (out_h, out_w)
    } else {
        (out_w, out_h)
    };
    let (off_x, off_y, step_x, step_y) =
        compute_crop_steps(src_w, src_h, scale_w, scale_h, zoom_tenths);
    let box_downscale = step_x >= 1.8 && step_y >= 1.8;
    let max_x = src_w - 1;
    let max_y = src_h - 1;

    out.resize(out_w * out_h * 3, 0);
    // Horizontal sensor-row scan keeps source reads sequential in L1 cache while writing to L3-resident output.
    for sy_idx in 0..scale_h {
        let fy = (off_y + (sy_idx as f32 + 0.5) * step_y - 0.5).clamp(0.0, max_y as f32);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(max_y);
        let row0 = y0 * src_w * 3;
        let row1 = y1 * src_w * 3;
        let wy = fy - y0 as f32;
        let inv_wy = 1.0 - wy;

        for sx_idx in 0..scale_w {
            let fx = (off_x + (sx_idx as f32 + 0.5) * step_x - 0.5).clamp(0.0, max_x as f32);
            let x0 = fx as usize;
            let x1 = (x0 + 1).min(max_x);
            let c0 = x0 * 3;
            let c1 = x1 * 3;
            let p00 = row0 + c0;
            let p01 = row0 + c1;
            let p10 = row1 + c0;
            let p11 = row1 + c1;

            let (r, g, b) = if box_downscale {
                let r = (u16::from(src[p00])
                    + u16::from(src[p01])
                    + u16::from(src[p10])
                    + u16::from(src[p11])
                    + 2)
                    >> 2;
                let g = (u16::from(src[p00 + 1])
                    + u16::from(src[p01 + 1])
                    + u16::from(src[p10 + 1])
                    + u16::from(src[p11 + 1])
                    + 2)
                    >> 2;
                let b = (u16::from(src[p00 + 2])
                    + u16::from(src[p01 + 2])
                    + u16::from(src[p10 + 2])
                    + u16::from(src[p11 + 2])
                    + 2)
                    >> 2;
                (r as u8, g as u8, b as u8)
            } else {
                let wx = fx - x0 as f32;
                let inv_wx = 1.0 - wx;
                let w00 = inv_wx * inv_wy;
                let w01 = wx * inv_wy;
                let w10 = inv_wx * wy;
                let w11 = wx * wy;
                let r = (f32::from(src[p00]) * w00
                    + f32::from(src[p01]) * w01
                    + f32::from(src[p10]) * w10
                    + f32::from(src[p11]) * w11
                    + 0.5) as u8;
                let g = (f32::from(src[p00 + 1]) * w00
                    + f32::from(src[p01 + 1]) * w01
                    + f32::from(src[p10 + 1]) * w10
                    + f32::from(src[p11 + 1]) * w11
                    + 0.5) as u8;
                let b = (f32::from(src[p00 + 2]) * w00
                    + f32::from(src[p01 + 2]) * w01
                    + f32::from(src[p10 + 2]) * w10
                    + f32::from(src[p11 + 2]) * w11
                    + 0.5) as u8;
                (r, g, b)
            };
            let (ox, oy) = match rot {
                90 => (sy_idx, scale_w - 1 - sx_idx),
                180 => (scale_w - 1 - sx_idx, scale_h - 1 - sy_idx),
                270 => (scale_h - 1 - sy_idx, sx_idx),
                _ => (sx_idx, sy_idx),
            };
            let dst = (oy * out_w + ox) * 3;
            out[dst] = r;
            out[dst + 1] = g;
            out[dst + 2] = b;
        }
    }
}

/// Gentle non-clipping Sony IMX 3x3 sRGB CCM (row sums = 1.00, preserves neutral greys within <=10%
/// without driving dim indoor channels to zero).
const IMX_SRGB_CCM: [[f32; 3]; 3] = [
    [1.30, -0.22, -0.08],
    [-0.18, 1.28, -0.10],
    [-0.06, -0.26, 1.32],
];

const SRGB_LUT_SIZE: usize = 4096;
const SRGB_LUT_MAX_IN: f32 = 2.0;

struct IspLuts {
    degamma: [f32; 256],
    encode_srgb: [u8; SRGB_LUT_SIZE],
}

fn isp_luts() -> &'static IspLuts {
    static LUTS: OnceLock<IspLuts> = OnceLock::new();
    LUTS.get_or_init(|| {
        let mut degamma = [0.0f32; 256];
        for (i, slot) in degamma.iter_mut().enumerate() {
            let v = (i as f32) / 255.0;
            *slot = v * v;
        }
        let mut encode_srgb = [0u8; SRGB_LUT_SIZE];
        for (i, slot) in encode_srgb.iter_mut().enumerate() {
            let mut v = (i as f32) / ((SRGB_LUT_SIZE - 1) as f32) * SRGB_LUT_MAX_IN;
            if v > 0.75 {
                v = 0.75 + 0.25 * ((v - 0.75) / 0.35).tanh();
            }
            v = v.clamp(0.0, 1.0);
            let s = if v <= 0.003_130_8 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            *slot = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        IspLuts {
            degamma,
            encode_srgb,
        }
    })
}

#[inline]
fn linear_to_srgb_u8(v: f32, lut: &[u8; SRGB_LUT_SIZE]) -> u8 {
    if v <= 0.0 {
        return 0;
    }
    let idx = ((v / SRGB_LUT_MAX_IN) * ((SRGB_LUT_SIZE - 1) as f32) + 0.5) as usize;
    lut[idx.min(SRGB_LUT_SIZE - 1)]
}

/// Apply black-pedestal cleanup, robust grey-world AWB, adaptive indoor exposure gain, 3x3 sRGB CCM,
/// and filmic sRGB tone curve in place on an `RGB24` image.
pub(crate) fn apply_linear_colour_isp(rgb: &mut [u8], state: &mut IspTemporalState) {
    let pixel_count = rgb.len() / 3;
    if pixel_count == 0 {
        return;
    }
    let luts = isp_luts();
    let stride = (pixel_count / 2048).max(1);
    let sample_cap = pixel_count.div_ceil(stride);
    let mut sr = Vec::with_capacity(sample_cap);
    let mut sg = Vec::with_capacity(sample_cap);
    let mut sb = Vec::with_capacity(sample_cap);
    for idx in (0..pixel_count).step_by(stride) {
        let base = idx * 3;
        sr.push(luts.degamma[usize::from(rgb[base])]);
        sg.push(luts.degamma[usize::from(rgb[base + 1])]);
        sb.push(luts.degamma[usize::from(rgb[base + 2])]);
    }
    let n = sr.len();
    sr.sort_unstable_by(f32::total_cmp);
    sg.sort_unstable_by(f32::total_cmp);
    sb.sort_unstable_by(f32::total_cmp);

    let p2 = (n * 2) / 100;
    let sub_r = (sr[p2] * 0.50).min(0.012);
    let sub_g = (sg[p2] * 0.50).min(0.018);
    let sub_b = (sb[p2] * 0.50).min(0.012);

    let mut mr = 0.0f32;
    let mut mg = 0.0f32;
    let mut mb = 0.0f32;
    let mut mid_count = 0usize;
    let mut all_r = 0.0f32;
    let mut all_g = 0.0f32;
    let mut all_b = 0.0f32;
    for idx in (0..pixel_count).step_by(stride) {
        let base = idx * 3;
        let r = (luts.degamma[usize::from(rgb[base])] - sub_r).max(0.0);
        let g = (luts.degamma[usize::from(rgb[base + 1])] - sub_g).max(0.0);
        let b = (luts.degamma[usize::from(rgb[base + 2])] - sub_b).max(0.0);
        all_r += r;
        all_g += g;
        all_b += b;
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if (0.001..=0.88).contains(&luma) {
            mr += r;
            mg += g;
            mb += b;
            mid_count += 1;
        }
    }
    let (avg_r, avg_g, avg_b) = if mid_count >= (n / 200).max(16) {
        let denom = mid_count as f32;
        (mr / denom, mg / denom, mb / denom)
    } else {
        let denom = n as f32;
        (all_r / denom, all_g / denom, all_b / denom)
    };
    let raw_gain_r = (avg_g.max(1e-5) / avg_r.max(1e-5)).clamp(0.40, 8.0);
    let raw_gain_b = (avg_g.max(1e-5) / avg_b.max(1e-5)).clamp(0.40, 8.0);

    let mut lumas = Vec::with_capacity(n);
    let mut sum_luma = 0.0f32;
    for idx in (0..pixel_count).step_by(stride) {
        let base = idx * 3;
        let r = (luts.degamma[usize::from(rgb[base])] - sub_r).max(0.0) * raw_gain_r;
        let g = (luts.degamma[usize::from(rgb[base + 1])] - sub_g).max(0.0);
        let b = (luts.degamma[usize::from(rgb[base + 2])] - sub_b).max(0.0) * raw_gain_b;
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        sum_luma += l;
        lumas.push(l);
    }
    lumas.sort_unstable_by(f32::total_cmp);
    let mean_luma = sum_luma / (n as f32);
    let p95_luma = lumas[(n * 95) / 100];

    let raw_exp_gain = if p95_luma < 0.0015 {
        1.0
    } else {
        let from_mean = 0.20 / mean_luma.max(0.008);
        let from_p95 = 0.85 / p95_luma.max(0.05);
        from_mean.min(from_p95).clamp(1.0, 6.5)
    };

    let (gain_r, gain_b, exp_gain) = state.smooth(raw_gain_r, raw_gain_b, raw_exp_gain);
    let gr = gain_r * exp_gain;
    let gg = exp_gain;
    let gb = gain_b * exp_gain;
    let m00 = IMX_SRGB_CCM[0][0] * gr;
    let m01 = IMX_SRGB_CCM[0][1] * gg;
    let m02 = IMX_SRGB_CCM[0][2] * gb;
    let m10 = IMX_SRGB_CCM[1][0] * gr;
    let m11 = IMX_SRGB_CCM[1][1] * gg;
    let m12 = IMX_SRGB_CCM[1][2] * gb;
    let m20 = IMX_SRGB_CCM[2][0] * gr;
    let m21 = IMX_SRGB_CCM[2][1] * gg;
    let m22 = IMX_SRGB_CCM[2][2] * gb;

    let mut lut_r = [0.0f32; 256];
    let mut lut_g = [0.0f32; 256];
    let mut lut_b = [0.0f32; 256];
    for i in 0..256 {
        let v = luts.degamma[i];
        lut_r[i] = (v - sub_r).max(0.0);
        lut_g[i] = (v - sub_g).max(0.0);
        lut_b[i] = (v - sub_b).max(0.0);
    }

    for px in rgb.as_chunks_mut::<3>().0 {
        let r = lut_r[usize::from(px[0])];
        let g = lut_g[usize::from(px[1])];
        let b = lut_b[usize::from(px[2])];
        px[0] = linear_to_srgb_u8(m00 * r + m01 * g + m02 * b, &luts.encode_srgb);
        px[1] = linear_to_srgb_u8(m10 * r + m11 * g + m12 * b, &luts.encode_srgb);
        px[2] = linear_to_srgb_u8(m20 * r + m21 * g + m22 * b, &luts.encode_srgb);
    }
}

// =================================================================================================
// Minimal spec-compliant ITU-T T.81 baseline 4:2:0 JPEG encoder (zero unsafe, zero external crates).
// =================================================================================================

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const STD_LUMA_QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const STD_CHROMA_QUANT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_LUMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_CHROMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_LUMA_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const AC_CHROMA_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

struct HuffTable {
    codes: [u16; 256],
    lens: [u8; 256],
}

fn build_huff(bits: &[u8; 16], vals: &[u8]) -> HuffTable {
    let mut table = HuffTable {
        codes: [0; 256],
        lens: [0; 256],
    };
    let mut code: u16 = 0;
    let mut k = 0usize;
    for (len_idx, &count) in bits.iter().enumerate() {
        let bit_len = (len_idx + 1) as u8;
        for _ in 0..count {
            let sym = usize::from(vals[k]);
            table.codes[sym] = code;
            table.lens[sym] = bit_len;
            code = code.wrapping_add(1);
            k += 1;
        }
        code <<= 1;
    }
    table
}

struct JpegStaticTables {
    dc_luma: HuffTable,
    ac_luma: HuffTable,
    dc_chroma: HuffTable,
    ac_chroma: HuffTable,
}

fn jpeg_tables() -> &'static JpegStaticTables {
    static TABLES: OnceLock<JpegStaticTables> = OnceLock::new();
    TABLES.get_or_init(|| JpegStaticTables {
        dc_luma: build_huff(&DC_LUMA_BITS, &DC_LUMA_VALS),
        ac_luma: build_huff(&AC_LUMA_BITS, &AC_LUMA_VALS),
        dc_chroma: build_huff(&DC_CHROMA_BITS, &DC_CHROMA_VALS),
        ac_chroma: build_huff(&AC_CHROMA_BITS, &AC_CHROMA_VALS),
    })
}

fn scale_quant_table(base: &[u8; 64], quality: u8) -> [u8; 64] {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut out = [0u8; 64];
    for i in 0..64 {
        let v = (u32::from(base[i]) * scale + 50) / 100;
        out[i] = v.clamp(1, 255) as u8;
    }
    out
}

const AAN_SCALE: [f32; 8] = [
    1.0,
    1.387_039_9,
    1.306_563,
    1.175_875_5,
    1.0,
    0.785_694_96,
    0.541_196_1,
    0.275_899_38,
];

fn prepare_fdct_quant(quant: &[u8; 64]) -> [f32; 64] {
    let mut inv = [0.0f32; 64];
    for (row, &s_row) in AAN_SCALE.iter().enumerate() {
        for (col, &s_col) in AAN_SCALE.iter().enumerate() {
            let i = row * 8 + col;
            inv[i] = 1.0 / (f32::from(quant[i]) * s_row * s_col * 8.0);
        }
    }
    inv
}

fn fdct_8x8(block: &mut [f32; 64]) {
    const C1: f32 = 0.707_106_77;
    const C2: f32 = 0.382_683_43;
    const C3: f32 = 0.541_196_1;
    const C4: f32 = 1.306_563;

    for row in 0..8 {
        let o = row * 8;
        let t0 = block[o] + block[o + 7];
        let t7 = block[o] - block[o + 7];
        let t1 = block[o + 1] + block[o + 6];
        let t6 = block[o + 1] - block[o + 6];
        let t2 = block[o + 2] + block[o + 5];
        let t5 = block[o + 2] - block[o + 5];
        let t3 = block[o + 3] + block[o + 4];
        let t4 = block[o + 3] - block[o + 4];

        let t10 = t0 + t3;
        let t13 = t0 - t3;
        let t11 = t1 + t2;
        let t12 = t1 - t2;

        block[o] = t10 + t11;
        block[o + 4] = t10 - t11;
        let z1 = (t12 + t13) * C1;
        block[o + 2] = t13 + z1;
        block[o + 6] = t13 - z1;

        let t10 = t4 + t5;
        let t11 = t5 + t6;
        let t12 = t6 + t7;
        let z5 = (t10 - t12) * C2;
        let z2 = C3 * t10 + z5;
        let z4 = C4 * t12 + z5;
        let z3 = t11 * C1;
        let z11 = t7 + z3;
        let z13 = t7 - z3;
        block[o + 5] = z13 + z2;
        block[o + 3] = z13 - z2;
        block[o + 1] = z11 + z4;
        block[o + 7] = z11 - z4;
    }

    for col in 0..8 {
        let t0 = block[col] + block[56 + col];
        let t7 = block[col] - block[56 + col];
        let t1 = block[8 + col] + block[48 + col];
        let t6 = block[8 + col] - block[48 + col];
        let t2 = block[16 + col] + block[40 + col];
        let t5 = block[16 + col] - block[40 + col];
        let t3 = block[24 + col] + block[32 + col];
        let t4 = block[24 + col] - block[32 + col];

        let t10 = t0 + t3;
        let t13 = t0 - t3;
        let t11 = t1 + t2;
        let t12 = t1 - t2;

        block[col] = t10 + t11;
        block[32 + col] = t10 - t11;
        let z1 = (t12 + t13) * C1;
        block[16 + col] = t13 + z1;
        block[48 + col] = t13 - z1;

        let t10 = t4 + t5;
        let t11 = t5 + t6;
        let t12 = t6 + t7;
        let z5 = (t10 - t12) * C2;
        let z2 = C3 * t10 + z5;
        let z4 = C4 * t12 + z5;
        let z3 = t11 * C1;
        let z11 = t7 + z3;
        let z13 = t7 - z3;
        block[40 + col] = z13 + z2;
        block[24 + col] = z13 - z2;
        block[8 + col] = z11 + z4;
        block[56 + col] = z11 - z4;
    }
}

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl BitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u16, len: u8) {
        if len == 0 {
            return;
        }
        let n = u32::from(len);
        self.bit_buf = (self.bit_buf << n) | u64::from(bits);
        self.bit_count += n;
        while self.bit_count >= 8 {
            self.bit_count -= 8;
            let byte = ((self.bit_buf >> self.bit_count) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush_pad(&mut self) {
        if self.bit_count > 0 {
            let pad = 8 - self.bit_count;
            let mask = (1u16 << pad) - 1;
            self.write_bits(mask, pad as u8);
        }
    }
}

#[inline]
fn category_and_bits(v: i32) -> (u8, u16) {
    if v == 0 {
        return (0, 0);
    }
    let abs = v.unsigned_abs();
    let cat = (32 - abs.leading_zeros()) as u8;
    let bits = if v > 0 {
        v as u16
    } else {
        (v - 1) as u16 & ((1u16 << cat) - 1)
    };
    (cat, bits)
}

fn encode_block(
    block: &mut [f32; 64],
    inv_quant: &[f32; 64],
    dc_table: &HuffTable,
    ac_table: &HuffTable,
    prev_dc: &mut i32,
    bw: &mut BitWriter,
) {
    fdct_8x8(block);
    let mut zz = [0i32; 64];
    for i in 0..64 {
        let src_i = ZIGZAG[i];
        let v = block[src_i] * inv_quant[src_i];
        zz[i] = if v >= 0.0 {
            (v + 0.5) as i32
        } else {
            (v - 0.5) as i32
        };
    }

    let dc_diff = zz[0] - *prev_dc;
    *prev_dc = zz[0];
    let (dc_cat, dc_bits) = category_and_bits(dc_diff);
    let dc_sym = usize::from(dc_cat);
    bw.write_bits(dc_table.codes[dc_sym], dc_table.lens[dc_sym]);
    bw.write_bits(dc_bits, dc_cat);

    let mut end = 63usize;
    while end > 0 && zz[end] == 0 {
        end -= 1;
    }
    let mut i = 1usize;
    while i <= end {
        let mut zeros = 0u8;
        while i <= end && zz[i] == 0 {
            zeros += 1;
            i += 1;
            if zeros == 16 {
                bw.write_bits(ac_table.codes[0xF0], ac_table.lens[0xF0]);
                zeros = 0;
            }
        }
        if i <= end {
            let (cat, bits) = category_and_bits(zz[i]);
            let sym = usize::from((zeros << 4) | cat);
            bw.write_bits(ac_table.codes[sym], ac_table.lens[sym]);
            bw.write_bits(bits, cat);
            i += 1;
        }
    }
    if end < 63 {
        bw.write_bits(ac_table.codes[0x00], ac_table.lens[0x00]);
    }
}

fn write_dqt(out: &mut Vec<u8>, id: u8, quant: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id]);
    for &zz in &ZIGZAG {
        out.push(quant[zz]);
    }
}

fn write_dht(out: &mut Vec<u8>, class_id: u8, bits: &[u8; 16], vals: &[u8]) {
    let len = (2 + 1 + 16 + vals.len()) as u16;
    out.extend_from_slice(&[0xFF, 0xC4, (len >> 8) as u8, len as u8, class_id]);
    out.extend_from_slice(bits);
    out.extend_from_slice(vals);
}

/// Encode an `RGB24` image into a standard JFIF baseline 4:2:0 JPEG (`FF D8 ... FF D9`).
pub(crate) fn encode_jpeg_420(rgb: &[u8], width: usize, height: usize, quality: u8) -> Vec<u8> {
    let q_luma = scale_quant_table(&STD_LUMA_QUANT, quality);
    let q_chroma = scale_quant_table(&STD_CHROMA_QUANT, quality);
    let inv_luma = prepare_fdct_quant(&q_luma);
    let inv_chroma = prepare_fdct_quant(&q_chroma);
    let tables = jpeg_tables();

    let mut bw = BitWriter::with_capacity((width * height) / 4 + 1024);
    bw.out.extend_from_slice(&[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00,
    ]);
    write_dqt(&mut bw.out, 0, &q_luma);
    write_dqt(&mut bw.out, 1, &q_chroma);
    bw.out.extend_from_slice(&[
        0xFF,
        0xC0,
        0x00,
        17,
        8,
        ((height >> 8) & 0xFF) as u8,
        (height & 0xFF) as u8,
        ((width >> 8) & 0xFF) as u8,
        (width & 0xFF) as u8,
        3,
        1,
        0x22,
        0,
        2,
        0x11,
        1,
        3,
        0x11,
        1,
    ]);
    write_dht(&mut bw.out, 0x00, &DC_LUMA_BITS, &DC_LUMA_VALS);
    write_dht(&mut bw.out, 0x10, &AC_LUMA_BITS, &AC_LUMA_VALS);
    write_dht(&mut bw.out, 0x01, &DC_CHROMA_BITS, &DC_CHROMA_VALS);
    write_dht(&mut bw.out, 0x11, &AC_CHROMA_BITS, &AC_CHROMA_VALS);
    bw.out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0x00, 0x3F, 0x00,
    ]);

    let mut prev_dc_y = 0i32;
    let mut prev_dc_cb = 0i32;
    let mut prev_dc_cr = 0i32;
    let mut y_blocks = [[0.0f32; 64]; 4];
    let mut cb_block = [0.0f32; 64];
    let mut cr_block = [0.0f32; 64];

    for mcu_y in (0..height).step_by(16) {
        for mcu_x in (0..width).step_by(16) {
            cb_block.fill(0.0);
            cr_block.fill(0.0);
            for dy in 0..16 {
                let sy = (mcu_y + dy).min(height - 1);
                let row_off = sy * width * 3;
                let by = (dy >> 3) * 2;
                let sub_y = (dy & 7) * 8;
                let c_row = (dy >> 1) * 8;
                for dx in 0..16 {
                    let sx = (mcu_x + dx).min(width - 1);
                    let off = row_off + sx * 3;
                    let r = f32::from(rgb[off]);
                    let g = f32::from(rgb[off + 1]);
                    let b = f32::from(rgb[off + 2]);
                    let y = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                    let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                    let b_idx = by + (dx >> 3);
                    y_blocks[b_idx][sub_y + (dx & 7)] = y;
                    let c_idx = c_row + (dx >> 1);
                    cb_block[c_idx] += cb * 0.25;
                    cr_block[c_idx] += cr * 0.25;
                }
            }
            for yb in &mut y_blocks {
                encode_block(
                    yb,
                    &inv_luma,
                    &tables.dc_luma,
                    &tables.ac_luma,
                    &mut prev_dc_y,
                    &mut bw,
                );
            }
            encode_block(
                &mut cb_block,
                &inv_chroma,
                &tables.dc_chroma,
                &tables.ac_chroma,
                &mut prev_dc_cb,
                &mut bw,
            );
            encode_block(
                &mut cr_block,
                &inv_chroma,
                &tables.dc_chroma,
                &tables.ac_chroma,
                &mut prev_dc_cr,
                &mut bw,
            );
        }
    }

    bw.flush_pad();
    bw.out.extend_from_slice(&[0xFF, 0xD9]);
    bw.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::camera_media::jpeg_dimensions;

    fn synthetic_quad_bayer_softisp_frame(w: usize, h: usize) -> Vec<u8> {
        let mut raw = vec![0u8; w * h * 3];
        for qy in 0..(h / 4) {
            for qx in 0..(w / 4) {
                let (sr, sg, sb): (u8, u8, u8) = if qx < (w / 12) {
                    (120, 35, 30)
                } else if qx < (w / 6) {
                    (35, 120, 35)
                } else {
                    (30, 35, 120)
                };
                let y0 = qy * 4;
                let x0 = qx * 4;
                let set_g = |buf: &mut [u8], x: usize, y: usize, val: u8| {
                    let o = (y * w + x) * 3;
                    buf[o] = 10;
                    buf[o + 1] = val;
                    buf[o + 2] = 10;
                };
                set_g(&mut raw, x0 + 1, y0, sr);
                set_g(&mut raw, x0, y0 + 1, sr);
                set_g(&mut raw, x0 + 3, y0, sg);
                set_g(&mut raw, x0 + 2, y0 + 1, sg);
                set_g(&mut raw, x0 + 1, y0 + 2, sg);
                set_g(&mut raw, x0, y0 + 3, sg);
                set_g(&mut raw, x0 + 3, y0 + 2, sb);
                set_g(&mut raw, x0 + 2, y0 + 3, sb);
            }
        }
        raw
    }

    #[test]
    fn quad_bayer_direct_stride_recovers_distinct_red_green_blue_channels() {
        let raw = synthetic_quad_bayer_softisp_frame(48, 32);
        let cfg = IspPipelineConfig {
            src_width: 48,
            src_height: 32,
            preview_width: 12,
            preview_height: 8,
            photo_width: 12,
            photo_height: 8,
            rotation_degrees: 0,
            zoom_tenths: 10,
            preview_jpeg_quality: 74,
            photo_jpeg_quality: 85,
            mode: RawSensorMode::QuadBayerSoftIsp,
        };
        let mut state = IspTemporalState::default();
        let mut out = Vec::new();
        assert!(process_raw_rgb_frame_at(
            &raw, &cfg, 12, 8, &mut state, &mut out
        ));
        assert_eq!(out.len(), 12 * 8 * 3);

        let px = |x: usize, y: usize| -> (u8, u8, u8) {
            let o = (y * 12 + x) * 3;
            (out[o], out[o + 1], out[o + 2])
        };
        let left = px(1, 4);
        let mid = px(5, 4);
        let right = px(10, 4);
        assert!(
            left.0 > left.1 + 40 && left.0 > left.2 + 40,
            "left={left:?}"
        );
        assert!(mid.1 > mid.0 + 40 && mid.1 > mid.2 + 40, "mid={mid:?}");
        assert!(
            right.2 > right.0 + 40 && right.2 > right.1 + 40,
            "right={right:?}"
        );
    }

    #[test]
    fn dim_green_tinted_indoor_frame_lifts_to_neutral_bright_colour() {
        let mut rgb = Vec::with_capacity(64 * 64 * 3);
        for _ in 0..(64 * 64) {
            rgb.extend_from_slice(&[38, 52, 26]);
        }
        let mut state = IspTemporalState::default();
        apply_linear_colour_isp(&mut rgb, &mut state);
        let (r, g, b) = (rgb[0], rgb[1], rgb[2]);
        assert!(r >= 100 && g >= 100 && b >= 100, "too dark: ({r},{g},{b})");
        assert!(
            r.abs_diff(g) <= 12 && b.abs_diff(g) <= 12,
            "green cast remained: ({r},{g},{b})"
        );
    }

    #[test]
    fn covered_lens_black_frame_stays_dark_without_amplifying_noise() {
        let mut rgb = vec![1u8; 32 * 32 * 3];
        let mut state = IspTemporalState::default();
        apply_linear_colour_isp(&mut rgb, &mut state);
        assert!(
            rgb.iter().all(|&v| v <= 5),
            "covered frame amplified: {:?}",
            &rgb[..9]
        );
    }

    #[test]
    fn rotation_places_top_left_corner_at_expected_ccw_and_cw_positions() {
        let mut src = vec![20u8; 4 * 2 * 3];
        src[0] = 240;
        src[1] = 20;
        src[2] = 20;

        let mut ccw = Vec::new();
        sample_standard_rgb_direct_into(&src, 4, 2, 2, 4, 90, 10, &mut ccw);
        let bl = (3 * 2) * 3;
        assert!(
            ccw[bl] > 200 && ccw[bl + 1] < 50,
            "ccw bottom-left={:?}",
            &ccw[bl..bl + 3]
        );

        let mut cw = Vec::new();
        sample_standard_rgb_direct_into(&src, 4, 2, 2, 4, 270, 10, &mut cw);
        let tr = 3;
        assert!(
            cw[tr] > 200 && cw[tr + 1] < 50,
            "cw top-right={:?}",
            &cw[tr..tr + 3]
        );
    }

    #[test]
    fn preview_is_capped_to_360x640_while_shutter_encodes_full_720x1280() {
        assert_eq!(preview_isp_dimensions(720, 1280), (360, 640));
        assert_eq!(preview_isp_dimensions(480, 640), (480, 640));
        assert_eq!(preview_isp_dimensions(1080, 1920), (360, 640));

        let raw = synthetic_quad_bayer_softisp_frame(64, 48);
        let cfg = IspPipelineConfig {
            src_width: 64,
            src_height: 48,
            preview_width: 24,
            preview_height: 32,
            photo_width: 48,
            photo_height: 64,
            rotation_degrees: 90,
            zoom_tenths: 10,
            preview_jpeg_quality: 74,
            photo_jpeg_quality: 85,
            mode: RawSensorMode::QuadBayerSoftIsp,
        };
        let mut state = IspTemporalState::default();
        let mut scratch = Vec::new();
        let preview = process_raw_rgb_preview_jpeg(&raw, &cfg, &mut state, &mut scratch).unwrap();
        assert_eq!(jpeg_dimensions(&preview), Some((24, 32)));

        let photo = process_raw_rgb_photo_jpeg(&raw, &cfg, &mut state).unwrap();
        assert_eq!(jpeg_dimensions(&photo), Some((48, 64)));
    }

    #[test]
    fn severe_green_imx376_and_yellow_imx371_neutral_surfaces_balance_within_10_percent() {
        // Real captured OnePlus 6 indoor casts:
        // - imx376 dark green cast: midtone (13, 36, 12) with shadow floor (3, 6, 3)
        // - imx371 warm yellow cast: midtone (120, 125, 69) with shadow floor (10, 12, 8)
        for (name, shadow, midtone) in [
            ("imx376-green-cast", [3u8, 6, 3], [13u8, 36, 12]),
            ("imx371-yellow-cast", [10u8, 12, 8], [120u8, 125, 69]),
        ] {
            let mut rgb = Vec::with_capacity(64 * 64 * 3);
            for i in 0..(64 * 64) {
                rgb.extend_from_slice(if i < 200 { &shadow } else { &midtone });
            }
            let mut state = IspTemporalState::default();
            apply_linear_colour_isp(&mut rgb, &mut state);
            let mut sum = [0u64; 3];
            let mid_pixels = &rgb[200 * 3..];
            let count = (mid_pixels.len() / 3) as f64;
            for px in mid_pixels.as_chunks::<3>().0 {
                sum[0] += u64::from(px[0]);
                sum[1] += u64::from(px[1]);
                sum[2] += u64::from(px[2]);
            }
            let (r, g, b) = (
                sum[0] as f64 / count,
                sum[1] as f64 / count,
                sum[2] as f64 / count,
            );
            assert!(
                g >= 80.0,
                "{name} stayed too dark: RGB=({r:.1},{g:.1},{b:.1})"
            );
            let rg = r / g;
            let bg = b / g;
            assert!(
                (0.90..=1.10).contains(&rg) && (0.90..=1.10).contains(&bg),
                "{name} outside 10% grey-world tolerance: RGB=({r:.1},{g:.1},{b:.1}) R/G={rg:.3} B/G={bg:.3}"
            );
        }
    }
}
