// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Brightness-gated auto-exposure settling for Linux `libcamerasrc` still photos (Row 2471 Part A).
//!
//! `libcamera 0.4.0` SoftISP `Agc` steps exposure/gain by only +10% per frame, so a cold stream in
//! indoor lamplight (100-300 lux) reaches ~42/255 at frame 8 and needs ~0.7-2.0 s to settle near
//! ~117/255. This module inspects baseline JPEG luminance directly from the Y-channel DC
//! coefficients (sub-millisecond, zero extra crates) so:
//! - Already-settled scenes (daylight / warm sensor) still finish at frame 8 with zero added delay.
//! - Lamplight scenes wait until brightness stands still across 3 consecutive frames.
//! - Dark rooms (flat studio black Y ~ 16-17/255) and slowly climbing scenes never hang: a flat
//!   dark floor confirms by 1.0 s and every capture is hard-capped at 2.5 s.
use std::time::Duration;

/// Minimum frames to read before accepting a still photo (matches `LIBCAMERA_SETTLE_FRAMES`).
pub(crate) const PHOTO_MIN_SETTLE_FRAMES: u32 = 8;
/// Maximum frame count ceiling (`identity eos-after`) for a settled `libcamerasrc` still stream
/// (~3 s at 30 fps, above the 2.5 s wall-clock cap so `PhotoExposureSettler` decides cleanly).
pub(crate) const LIBCAMERA_PHOTO_MAX_FRAMES: u32 = 90;
/// Hard wall-clock cap for still-photo exposure settling so neither dark rooms nor slow scenes hang.
pub(crate) const PHOTO_MAX_SETTLE_WAIT: Duration = Duration::from_millis(2500);
/// Maximum time to wait when brightness stays pinned on the dark floor (`<= PHOTO_DARK_FLOOR_LUMA`)
/// before accepting what the sensor has.
pub(crate) const PHOTO_DARK_FLOOR_CONFIRM_WAIT: Duration = Duration::from_millis(1000);
/// Frame-to-frame mean luma delta (`0..255` scale) considered standing still.
pub(crate) const PHOTO_STABLE_DELTA_LUMA: f32 = 2.0;
/// Consecutive stable deltas required before declaring brightness settled.
pub(crate) const PHOTO_STABLE_CONSECUTIVE: u32 = 3;
/// Studio-range black floor threshold (`Y = 16-17` for pure sensor black after `videoconvert`).
pub(crate) const PHOTO_DARK_FLOOR_LUMA: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettleDecision {
    Continue,
    TakeNow,
}

#[derive(Debug, Clone)]
pub(crate) struct PhotoExposureSettler {
    min_frames: u32,
    max_wait: Duration,
    dark_confirm_wait: Duration,
    prev_luma: Option<f32>,
    stable_steps: u32,
}

impl Default for PhotoExposureSettler {
    fn default() -> Self {
        Self::new(
            PHOTO_MIN_SETTLE_FRAMES,
            PHOTO_MAX_SETTLE_WAIT,
            PHOTO_DARK_FLOOR_CONFIRM_WAIT,
        )
    }
}

impl PhotoExposureSettler {
    pub fn new(min_frames: u32, max_wait: Duration, dark_confirm_wait: Duration) -> Self {
        Self {
            min_frames,
            max_wait,
            dark_confirm_wait,
            prev_luma: None,
            stable_steps: 0,
        }
    }

    /// Observe frame `frame_index` (1-based) arriving `elapsed` after the first frame, with its
    /// decoded mean luminance (`0..255`, or `None` when the frame has no baseline JPEG scan data).
    pub fn observe(
        &mut self,
        frame_index: u32,
        elapsed: Duration,
        mean_luma: Option<f32>,
    ) -> SettleDecision {
        if let Some(luma) = mean_luma {
            let crossed_above_dark_floor = self
                .prev_luma
                .is_some_and(|prev| prev <= PHOTO_DARK_FLOOR_LUMA && luma > PHOTO_DARK_FLOOR_LUMA);
            if !crossed_above_dark_floor
                && self
                    .prev_luma
                    .is_some_and(|prev| (luma - prev).abs() <= PHOTO_STABLE_DELTA_LUMA)
            {
                self.stable_steps = self.stable_steps.saturating_add(1);
            } else {
                self.stable_steps = 0;
            }
            self.prev_luma = Some(luma);
        }

        if frame_index < self.min_frames {
            return SettleDecision::Continue;
        }
        if elapsed >= self.max_wait {
            return SettleDecision::TakeNow;
        }
        let Some(luma) = mean_luma else {
            // Non-baseline or synthetic minimal frames (e.g. test fixtures) settle at `min_frames`.
            return SettleDecision::TakeNow;
        };
        if self.stable_steps >= PHOTO_STABLE_CONSECUTIVE
            && (luma > PHOTO_DARK_FLOOR_LUMA || elapsed >= self.dark_confirm_wait)
        {
            return SettleDecision::TakeNow;
        }
        SettleDecision::Continue
    }
}

#[derive(Clone, Default)]
struct HuffmanTable {
    min_code: [i32; 17],
    max_code: [i32; 17],
    val_ptr: [usize; 17],
    values: Vec<u8>,
}

impl HuffmanTable {
    fn from_counts(counts: &[u8; 16], values: &[u8]) -> Option<Self> {
        let mut table = Self {
            min_code: [0; 17],
            max_code: [-1; 17],
            val_ptr: [0; 17],
            values: values.to_vec(),
        };
        let mut code: i32 = 0;
        let mut idx: usize = 0;
        for bits in 1..=16 {
            let count = usize::from(counts[bits - 1]);
            if idx + count > values.len() {
                return None;
            }
            if count > 0 {
                table.val_ptr[bits] = idx;
                table.min_code[bits] = code;
                table.max_code[bits] = code + (count as i32) - 1;
                idx += count;
                code += count as i32;
            } else {
                table.max_code[bits] = -1;
            }
            code <<= 1;
        }
        Some(table)
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        if b == 0xFF {
            let next = *self.data.get(self.pos)?;
            if next == 0x00 {
                self.pos += 1;
                return Some(0xFF);
            }
            // Unexpected marker inside entropy data: rewind so caller can handle restart/EOI.
            self.pos -= 1;
            return None;
        }
        Some(b)
    }

    fn fill(&mut self, needed: u8) -> Option<()> {
        while self.bit_count < needed {
            let byte = self.next_byte()?;
            self.bit_buf = (self.bit_buf << 8) | u32::from(byte);
            self.bit_count += 8;
        }
        Some(())
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        self.fill(n)?;
        self.bit_count -= n;
        let mask = (1u32 << n) - 1;
        Some((self.bit_buf >> self.bit_count) & mask)
    }

    fn decode_huff(&mut self, table: &HuffmanTable) -> Option<u8> {
        let mut code: i32 = 0;
        for bits in 1..=16 {
            let bit = self.read_bits(1)? as i32;
            code = (code << 1) | bit;
            if code <= table.max_code[bits] {
                let offset = (code - table.min_code[bits]) as usize;
                return table.values.get(table.val_ptr[bits] + offset).copied();
            }
        }
        None
    }

    fn align_and_skip_restart(&mut self) -> bool {
        self.bit_buf = 0;
        self.bit_count = 0;
        while self.pos + 1 < self.data.len() && self.data[self.pos] == 0xFF {
            let m = self.data[self.pos + 1];
            if m == 0xFF {
                self.pos += 1;
                continue;
            }
            if (0xD0..=0xD7).contains(&m) {
                self.pos += 2;
                return true;
            }
            break;
        }
        false
    }
}

fn extend_signed(bits: u32, size: u8) -> i32 {
    if size == 0 {
        return 0;
    }
    let half = 1u32 << (size - 1);
    if bits < half {
        (bits as i32) - ((1i32 << size) - 1)
    } else {
        bits as i32
    }
}

/// Compute the mean luminance (`0.0..=255.0`) of a baseline JPEG directly from its Y-channel
/// 8x8 DCT DC coefficients (`mean_block_Y = clamp(dc * Q[0] / 8 + 128, 0, 255)`).
/// Returns `None` for non-baseline, malformed, or scan-less JPEGs.
pub(crate) fn jpeg_mean_luma(bytes: &[u8]) -> Option<f32> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    let mut q_dc = [None::<u16>; 4];
    let mut dc_tables: [Option<HuffmanTable>; 4] = Default::default();
    let mut ac_tables: [Option<HuffmanTable>; 4] = Default::default();
    let mut width = 0u32;
    let mut height = 0u32;
    let mut frame_comps: Vec<(u8, u8, u8, usize)> = Vec::new(); // (id, h, v, qt)
    let mut restart_interval = 0u32;

    while pos + 1 < bytes.len() {
        while pos < bytes.len() && bytes[pos] != 0xFF {
            pos += 1;
        }
        while pos + 1 < bytes.len() && bytes[pos] == 0xFF && bytes[pos + 1] == 0xFF {
            pos += 1;
        }
        if pos + 1 >= bytes.len() {
            return None;
        }
        let marker = bytes[pos + 1];
        pos += 2;
        if marker == 0xD9 {
            return None;
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        if pos + 2 > bytes.len() {
            return None;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
        if seg_len < 2 || pos + seg_len > bytes.len() {
            return None;
        }
        let seg = &bytes[pos + 2..pos + seg_len];
        pos += seg_len;

        match marker {
            // DQT: capture DC quantizer Q[0] for each table id.
            0xDB => {
                let mut i = 0usize;
                while i < seg.len() {
                    let pq_tq = seg[i];
                    i += 1;
                    let precision = pq_tq >> 4;
                    let tq = usize::from(pq_tq & 0x0F);
                    if tq >= 4 {
                        return None;
                    }
                    if precision == 0 {
                        if i + 64 > seg.len() {
                            return None;
                        }
                        q_dc[tq] = Some(u16::from(seg[i]));
                        i += 64;
                    } else {
                        if i + 128 > seg.len() {
                            return None;
                        }
                        q_dc[tq] = Some(u16::from_be_bytes([seg[i], seg[i + 1]]));
                        i += 128;
                    }
                }
            }
            // SOF0 / SOF1: baseline or extended sequential DCT.
            0xC0 | 0xC1 => {
                if seg.len() < 6 || seg[0] != 8 {
                    return None;
                }
                height = u32::from(u16::from_be_bytes([seg[1], seg[2]]));
                width = u32::from(u16::from_be_bytes([seg[3], seg[4]]));
                let num_comp = usize::from(seg[5]);
                if num_comp == 0 || num_comp > 4 || seg.len() < 6 + num_comp * 3 {
                    return None;
                }
                frame_comps.clear();
                for c in 0..num_comp {
                    let base = 6 + c * 3;
                    let id = seg[base];
                    let hv = seg[base + 1];
                    let h = hv >> 4;
                    let v = hv & 0x0F;
                    let qt = usize::from(seg[base + 2]);
                    if h == 0 || v == 0 || qt >= 4 {
                        return None;
                    }
                    frame_comps.push((id, h, v, qt));
                }
            }
            // Progressive or unsupported SOF.
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            // DHT: Huffman tables.
            0xC4 => {
                let mut i = 0usize;
                while i < seg.len() {
                    if i + 17 > seg.len() {
                        return None;
                    }
                    let tc_th = seg[i];
                    let tc = tc_th >> 4;
                    let th = usize::from(tc_th & 0x0F);
                    if th >= 4 || tc > 1 {
                        return None;
                    }
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(&seg[i + 1..i + 17]);
                    let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    if i + 17 + total > seg.len() {
                        return None;
                    }
                    let table = HuffmanTable::from_counts(&counts, &seg[i + 17..i + 17 + total])?;
                    if tc == 0 {
                        dc_tables[th] = Some(table);
                    } else {
                        ac_tables[th] = Some(table);
                    }
                    i += 17 + total;
                }
            }
            // DRI: restart interval.
            0xDD => {
                if seg.len() == 2 {
                    restart_interval = u32::from(u16::from_be_bytes([seg[0], seg[1]]));
                }
            }
            // SOS: start of entropy-coded scan.
            0xDA => {
                if width == 0 || height == 0 || frame_comps.is_empty() || seg.is_empty() {
                    return None;
                }
                let ns = usize::from(seg[0]);
                if ns == 0 || seg.len() < 1 + ns * 2 + 3 {
                    return None;
                }
                let mut scan_comps = Vec::with_capacity(ns);
                for c in 0..ns {
                    let cid = seg[1 + c * 2];
                    let td_ta = seg[2 + c * 2];
                    let td = usize::from(td_ta >> 4);
                    let ta = usize::from(td_ta & 0x0F);
                    let (frame_idx, &(_, h, v, qt)) =
                        frame_comps.iter().enumerate().find(|(_, fc)| fc.0 == cid)?;
                    if td >= 4 || ta >= 4 {
                        return None;
                    }
                    scan_comps.push((frame_idx, h, v, qt, td, ta));
                }
                let max_h = u32::from(frame_comps.iter().map(|c| c.1).max().unwrap_or(1));
                let max_v = u32::from(frame_comps.iter().map(|c| c.2).max().unwrap_or(1));
                let mcu_cols = width.div_ceil(max_h * 8);
                let mcu_rows = height.div_ceil(max_v * 8);
                let total_mcus = mcu_cols.checked_mul(mcu_rows)?;
                if total_mcus == 0 {
                    return None;
                }
                let is_rgb = frame_comps.len() == 3
                    && frame_comps[0].0 == b'R'
                    && frame_comps[1].0 == b'G'
                    && frame_comps[2].0 == b'B';
                let mut q0_by_frame = [0.0f32; 4];
                for (idx, &(_, _, _, qt)) in frame_comps.iter().enumerate().take(4) {
                    q0_by_frame[idx] = f32::from(q_dc[qt]?);
                }

                let mut reader = BitReader::new(bytes, pos);
                let mut dc_pred = [0i32; 4];
                let mut comp_sum = [0.0f64; 4];
                let mut comp_blocks = [0u64; 4];

                for mcu in 0..total_mcus {
                    if restart_interval > 0 && mcu > 0 && mcu % restart_interval == 0 {
                        dc_pred = [0; 4];
                        if !reader.align_and_skip_restart() {
                            break;
                        }
                    }
                    for &(frame_idx, h, v, _qt, td, ta) in &scan_comps {
                        let dc_tbl = dc_tables[td].as_ref()?;
                        let ac_tbl = ac_tables[ta].as_ref()?;
                        let blocks = usize::from(h) * usize::from(v);
                        for _ in 0..blocks {
                            let s = reader.decode_huff(dc_tbl)?;
                            if s > 11 {
                                return None;
                            }
                            let diff_bits = reader.read_bits(s)?;
                            let dc = dc_pred[frame_idx].wrapping_add(extend_signed(diff_bits, s));
                            dc_pred[frame_idx] = dc;
                            if frame_idx == 0 || (is_rgb && frame_idx < 3) {
                                let val = ((dc as f32 * q0_by_frame[frame_idx]) / 8.0 + 128.0)
                                    .clamp(0.0, 255.0);
                                comp_sum[frame_idx] += f64::from(val);
                                comp_blocks[frame_idx] += 1;
                            }
                            // Skip the 63 AC coefficients of this 8x8 block.
                            let mut k = 1usize;
                            while k < 64 {
                                let rs = reader.decode_huff(ac_tbl)?;
                                if rs == 0x00 {
                                    break;
                                }
                                let run = usize::from(rs >> 4);
                                let size = rs & 0x0F;
                                if size == 0 {
                                    if rs == 0xF0 {
                                        k += 16;
                                    } else {
                                        break;
                                    }
                                } else {
                                    if size > 10 {
                                        return None;
                                    }
                                    reader.read_bits(size)?;
                                    k += run + 1;
                                }
                            }
                        }
                    }
                }
                if is_rgb {
                    if comp_blocks[0] > 0 && comp_blocks[1] > 0 && comp_blocks[2] > 0 {
                        let r = comp_sum[0] / comp_blocks[0] as f64;
                        let g = comp_sum[1] / comp_blocks[1] as f64;
                        let b = comp_sum[2] / comp_blocks[2] as f64;
                        return Some((0.299 * r + 0.587 * g + 0.114 * b) as f32);
                    }
                    return None;
                }
                return (comp_blocks[0] > 0)
                    .then_some((comp_sum[0] / comp_blocks[0] as f64) as f32);
            }
            _ => {}
        }
    }
    None
}
