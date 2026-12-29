// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08/MP-10/MP-11: native pixel contracts, supplementary to live masking.
use super::{
    ffi::{self, Codec, Rect, RowResult},
    raster,
};

fn open_codec(width: i32, height: i32, bitrate: i32, row_count: i32, reduced: i32) -> Codec {
    let codec = Codec(unsafe { ffi::cx_codec_open(width, height, bitrate, row_count, reduced) });
    assert!(
        !codec.0.is_null(),
        "native codec unavailable (cx_codec_open returned null): {}",
        super::codec_probe_report()
    );
    codec
}
#[test]
fn mp10_damage_five_ms_after_readback_does_not_wait_for_frame_boundary() {
    use std::time::Duration;
    let elapsed = Duration::from_millis(5);
    let wait = super::worker::readback_wait(true, true, elapsed);
    assert!(wait <= 2, "MP-10: damage with a free slot waits {wait}ms");
    assert!(super::worker::readback_due(
        true,
        false,
        elapsed + Duration::from_millis(wait as u64)
    ));
}
#[test]
fn mp11_capture_wait_keeps_slot_and_input_bounds() {
    use std::time::Duration;
    assert_eq!(
        super::worker::readback_wait(true, false, Duration::from_millis(5)),
        1000
    );
    assert!(!super::worker::readback_due(
        false,
        true,
        Duration::from_secs(1)
    ));
    assert!(super::worker::readback_due(true, true, Duration::ZERO));
    assert!(!super::worker::readback_due(
        true,
        false,
        Duration::from_millis(2)
    ));
    assert_eq!(
        super::worker::readback_wait(true, true, Duration::from_micros(2999)),
        1
    );
    assert_eq!(
        super::worker::readback_wait(false, true, Duration::ZERO),
        16
    );
}
#[test]
fn mp08_retina_noise_exact_reply_survives_worker_emission() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::{json, Value};
    let (w, h) = (2560, 1600);
    let mut source = vec![0; w * h * 4];
    let mut seed = 17u32;
    for pixel in source.chunks_exact_mut(4) {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        pixel.copy_from_slice(&[seed as u8, (seed >> 8) as u8, (seed >> 16) as u8, 255]);
    }
    let repair = super::exact::ExactPlan {
        pixels: source.clone(),
        tiles: Vec::new(),
        rectangles: (0..h)
            .step_by(128)
            .map(|y| [0, y as i32, w as i32, (y + 128).min(h) as i32])
            .collect(),
        w: w as i32,
        h: h as i32,
        patch: false,
        repair_only: true,
        revision: Some(1),
        started: 0.,
    }
    .finish()
    .unwrap();
    let serialized = serde_json::to_vec(&repair).unwrap();
    let mut wire = Vec::new();
    // Reproduce the former emitter refusal with real encoded repair bytes.
    assert!(serialized.len() > w * h * 4);
    assert!(super::worker::emit_to(
        &mut wire,
        json!({"reply":7,"length":serialized.len()}),
        &serialized,
        w * h * 4
    )
    .is_err());
    assert!(
        wire.is_empty(),
        "refused output must not write a partial packet"
    );
    assert!(super::worker::emit_to(
        &mut wire,
        json!({"reply":7,"length":serialized.len()}),
        &serialized,
        8 * 1024 * 1024
    )
    .is_err());
    super::worker::exact_reply_to(&mut wire, 7, repair).unwrap();
    let header_len = u32::from_be_bytes(wire[..4].try_into().unwrap()) as usize;
    let header: Value = serde_json::from_slice(&wire[4..4 + header_len]).unwrap();
    assert_eq!(header["reply"], 7);
    assert_eq!(header["length"], serialized.len());
    let decoded: Value = serde_json::from_slice(&wire[4 + header_len..]).unwrap();
    let mut restored = vec![0; w * h * 3];
    let mut covered = vec![false; w * h];
    for tile in decoded["repair_tiles"].as_array().unwrap() {
        let data = STANDARD
            .decode(tile["data_base64"].as_str().unwrap())
            .unwrap();
        let (tw, th, rgb) = webp_rgb(&data);
        assert!(data.len() <= (1024 * 1024 - 4096) * 3 / 4);
        let x = tile["x"].as_u64().unwrap() as usize;
        let y = tile["y"].as_u64().unwrap() as usize;
        for row in 0..th as usize {
            let start = (y + row) * w + x;
            for seen in &mut covered[start..start + tw as usize] {
                assert!(!*seen, "repair clips cannot overlap");
                *seen = true;
            }
            restored[start * 3..(start + tw as usize) * 3]
                .copy_from_slice(&rgb[row * tw as usize * 3..(row + 1) * tw as usize * 3]);
        }
    }
    assert!(covered.iter().all(|&seen| seen));
    if let Some(path) = std::env::var_os("CHARIOX_RETINA_REPLY_FIXTURE") {
        std::fs::write(path, &wire).unwrap();
    }
    for (native, exact) in source.chunks_exact(4).zip(restored.chunks_exact(3)) {
        assert_eq!(exact, &[native[2], native[1], native[0]]);
    }
    println!(
        "MP-08/MP-10/MP-11 Retina exact reply: {} bytes emitted; every native RGB pixel restored",
        serialized.len()
    );
}
#[test]
fn mp11_codec_lease_prevents_reuse_and_keeps_mapping_alive_after_owner_drop() {
    use std::os::unix::fs::DirBuilderExt;
    let root =
        std::env::temp_dir().join(format!("chariox-mp11-slot-{:032x}", rand::random::<u128>()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let mut slot = raster::Slot::create(&root, 0, 4096).unwrap();
    unsafe {
        *slot.pixels = 0x5a;
    }
    slot.serial = Some(7);
    let lease = slot.codec_lease();
    slot.serial = None; // Client timed out while the codec is still reading.
    assert!(
        !slot.available(),
        "MP-11: released slot remains codec-owned"
    );
    drop(lease);
    assert!(slot.available());
    let lease = slot.codec_lease();
    drop(slot); // Supervisor failure cannot unmap the encoder's input.
    assert_eq!(unsafe { *lease.pixels() }, 0x5a);
    drop(lease);
    std::fs::remove_dir(root).unwrap();
}
#[test]
fn mp08_warm_slots_take_no_page_fault_on_the_first_readback() {
    use std::os::unix::fs::DirBuilderExt;
    let root =
        std::env::temp_dir().join(format!("chariox-mp08-warm-{:032x}", rand::random::<u128>()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let length = 1920 * 1080 * 4;
    let slots: Vec<_> = (0..3)
        .map(|i| raster::Slot::create(&root, i, length).unwrap())
        .collect();
    raster::Slot::warm(&slots[1..]);
    let resident = |slot: &raster::Slot| {
        let mut pages = vec![0u8; length.div_ceil(4096)];
        assert_eq!(
            unsafe { libc::mincore(slot.pixels.cast(), length, pages.as_mut_ptr()) },
            0
        );
        pages.iter().filter(|p| **p & 1 == 1).count()
    };
    let total = length.div_ceil(4096);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (resident(&slots[1]) < total
        || resident(&slots[2]) < total
        || !slots[1..].iter().all(|s| s.available()))
        && std::time::Instant::now() < end
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(resident(&slots[0]), 0, "only the named slots take memory");
    assert_eq!([resident(&slots[1]), resident(&slots[2])], [total; 2]);
    assert!(
        slots.iter().all(|s| s.available() && s.bytes()[0] == 0),
        "warmed slots stay free and blank"
    );
    drop(slots);
    std::fs::remove_dir(root).unwrap();
}
#[test]
fn mp08_native_damage_covers_disjoint_changes_since_the_exact_base_and_rejects_dense_tiles() {
    let (w, h) = (1280, 800);
    let base = vec![255; w * h * 4];
    let mut current = base.clone();
    let mut bounds = [0; 4];
    let mut tiles = [0; 128];
    let diff = |raw: &[u8], bounds: &mut [i32; 4], tiles: &mut [i32; 128]| unsafe {
        ffi::cx_capture_difference(
            raw.as_ptr(),
            base.as_ptr(),
            w as i32,
            h as i32,
            bounds.as_mut_ptr(),
            tiles.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(diff(&current, &mut bounds, &mut tiles), 0);
    current[4 * (20 * w + 10)] = 0;
    assert_eq!(diff(&current, &mut bounds, &mut tiles), 1);
    assert_eq!(&tiles[..4], &[0, 0, 32, 32]);
    // An intermediate capture was not presented. Both changes must ship.
    current[4 * (780 * w + 1270)] = 0;
    assert_eq!(diff(&current, &mut bounds, &mut tiles), 2);
    assert_eq!(&tiles[..8], &[0, 0, 32, 32, 1248, 768, 1280, 800]);
    assert_eq!(bounds, [0, 20, 1280, 781]);
    for x in (0..w).step_by(32) {
        current[x * 4] = 0;
    }
    assert_eq!(
        diff(&current, &mut bounds, &mut tiles),
        -1,
        "more than 32 exact tiles takes full repair"
    );
    current.fill(0);
    assert_eq!(diff(&current, &mut bounds, &mut tiles), -1);
    assert_eq!(bounds, [0, 0, 1280, 800]);
}
#[test]
fn mp11_native_masks_intersect_offscreen_bounds_before_pointer_arithmetic() {
    let regions = serde_json::from_value::<Vec<raster::Region>>(serde_json::json!([
        {"x":-100.,"y":0.,"width":20.,"height":20.},
        {"x":-2.,"y":-2.,"width":4.,"height":4.},
        {"x":999.,"y":999.,"width":20.,"height":20.}
    ]))
    .unwrap();
    assert_eq!(
        raster::regions(&regions, 128, 128).unwrap(),
        vec![Rect {
            left: 0,
            top: 0,
            right: 2,
            bottom: 2
        }]
    );
    let original = vec![255; 128 * 128 * 4];
    let masked = raster::masked(
        &original,
        128,
        128,
        &raster::regions(&regions, 128, 128).unwrap(),
    );
    assert_eq!(&masked[..4], &[0, 0, 0, 255]);
    assert_eq!(&masked[(127 * 128 + 127) * 4..], &[255; 4]);
    assert_eq!(original, vec![255; 128 * 128 * 4]);
}
#[test]
fn mp08_native_palette_and_rgb_fallback_preserve_every_rgb_value() {
    for width in [128, 300] {
        let mut raw = Vec::new();
        for y in 0..2 {
            for x in 0..width {
                raw.extend_from_slice(&[(x % 256) as u8, (x / 256) as u8, y as u8, 0]);
            }
        }
        let bytes = raster::png(&raw, width, 2, width as usize * 4).unwrap();
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut out).unwrap();
        let pixels = &out[..info.buffer_size()];
        for (source, presented) in raw.chunks_exact(4).zip(pixels.chunks_exact(3)) {
            assert_eq!(presented, &[source[2], source[1], source[0]]);
        }
    }
}
#[test]
fn mp11_native_tile_only_plan_retains_exact_rgb_and_opaque_fallback_keeps_full_png() {
    use super::exact::ExactPlan;
    use base64::{engine::general_purpose::STANDARD, Engine};
    for repair_only in [true, false] {
        let plan = ExactPlan {
            pixels: vec![29; 128 * 128 * 4],
            tiles: Vec::new(),
            rectangles: vec![[4, 5, 8, 9]],
            w: 128,
            h: 128,
            patch: false,
            repair_only,
            revision: Some(17),
            started: 0.,
        };
        let value = plan.finish().unwrap();
        assert_eq!(value.get("data_base64").is_none(), repair_only);
        assert_eq!(value.get("native_repair").is_some(), repair_only);
        let tile = &value["repair_tiles"][0];
        assert_eq!(tile["format"], "webp");
        let data = STANDARD
            .decode(tile["data_base64"].as_str().unwrap())
            .unwrap();
        let (width, height, rgb) = webp_rgb(&data);
        assert_eq!((width, height), (4, 4));
        assert_eq!(rgb, vec![29; 4 * 4 * 3]);
        assert_eq!(value["native_revision"], 17);
    }
}
#[test]
fn mp11_native_codec_masks_before_conversion_and_guards_motion_settle_and_idr() {
    for row_count in [1, 8] {
        let codec = Codec(unsafe { ffi::cx_codec_open(128, 128, 8000000, row_count, 0) });
        assert!(!codec.0.is_null());
        let regions = [Rect {
            left: 36,
            top: 20,
            right: 70,
            bottom: 48,
        }];
        for cycle in 0..12 {
            let source = vec![if cycle % 2 == 0 { 220 } else { 128 }; 128 * 128 * 4];
            let before = source.clone();
            let mut rows = [RowResult::default(); 8];
            let count = unsafe {
                ffi::cx_codec_encode(
                    codec.0,
                    source.as_ptr(),
                    if cycle % 3 == 0 { 255 } else { 0 },
                    regions.as_ptr(),
                    regions.len(),
                    rows.as_mut_ptr(),
                )
            };
            assert_eq!(
                source, before,
                "native masking must not mutate immutable capture leases"
            );
            assert!(
                count >= 0,
                "decoded-output guard must accept opaque mask across native motion/IDR"
            );
            assert!(rows[..count as usize]
                .iter()
                .all(|r| r.length > 0 && r.length < 1024 * 1024));
            if cycle % 3 == 0 {
                assert_eq!(count, row_count);
                assert!(rows[..count as usize]
                    .iter()
                    .all(|r| r.key != 0 && r.sequence == 1));
            }
        }
    }
}
#[test]
fn mp08_native_exact_repairs_colored_pixels_and_retains_only_certified_neutrals_or_overlays() {
    for rows in [1, 8] {
        let codec = Codec(unsafe { ffi::cx_codec_open(128, 128, 8000000, rows, 0) });
        assert!(!codec.0.is_null());
        let mut raw = vec![255; 128 * 128 * 4];
        let mut output = [RowResult::default(); 8];
        assert_eq!(
            unsafe {
                ffi::cx_codec_encode(
                    codec.0,
                    raw.as_ptr(),
                    255,
                    std::ptr::null(),
                    0,
                    output.as_mut_ptr(),
                )
            },
            rows
        );
        let mut bounds = [0; 4];
        unsafe {
            ffi::cx_codec_repair_bounds(
                codec.0,
                raw.as_ptr(),
                std::ptr::null(),
                255,
                0,
                0,
                128,
                128,
                bounds.as_mut_ptr(),
            );
        }
        assert!(
            bounds[0] >= bounds[2] && bounds[1] >= bounds[3],
            "literal decoded white is exact"
        );
        raw[(64 * 128 + 64) * 4..(64 * 128 + 64) * 4 + 3].copy_from_slice(&[11, 22, 33]);
        unsafe {
            ffi::cx_codec_repair_bounds(
                codec.0,
                raw.as_ptr(),
                std::ptr::null(),
                255,
                0,
                0,
                128,
                128,
                bounds.as_mut_ptr(),
            );
        }
        assert_eq!(
            bounds,
            [64, 64, 65, 65],
            "uncertain RGB must receive opaque repair"
        );
        unsafe {
            ffi::cx_codec_repair_bounds(
                codec.0,
                raw.as_ptr(),
                raw.as_ptr(),
                0,
                0,
                0,
                128,
                128,
                bounds.as_mut_ptr(),
            );
        }
        assert!(
            bounds[0] >= bounds[2] && bounds[1] >= bounds[3],
            "an identical lossless overlay is exact"
        );
        unsafe {
            ffi::cx_codec_repair_bounds(
                codec.0,
                raw.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                128,
                128,
                bounds.as_mut_ptr(),
            );
        }
        assert_eq!(
            bounds,
            [0, 0, 128, 128],
            "no delivered reference certifies nothing"
        );
    }
}

#[test]
fn mp08_native_retina_sparse_damage_scales_physical_tiles_and_rejects_dense_motion() {
    let (w, h) = (2560usize, 1600usize);
    let base = vec![255; w * h * 4];
    let mut current = base.clone();
    let mut bounds = [0; 4];
    let mut tiles = [0; 512];
    let mut motion_height = 0;
    for n in 0..96 {
        let x = n % 32 * 32;
        let y = n / 32 * 32;
        current[(y * w + x) * 4] = 0;
    }
    let diff = |raw: &[u8],
                bounds: &mut [i32; 4],
                tiles: &mut [i32; 512],
                motion_height: &mut i32| unsafe {
        ffi::cx_capture_difference(
            raw.as_ptr(),
            base.as_ptr(),
            w as i32,
            h as i32,
            bounds.as_mut_ptr(),
            tiles.as_mut_ptr(),
            motion_height,
        )
    };
    assert_eq!(
        diff(&current, &mut bounds, &mut tiles, &mut motion_height),
        96
    );
    assert_eq!(
        motion_height, 65,
        "codec scheduling retains the proved adjacent vertical span"
    );
    assert_eq!(&tiles[..4], &[0, 0, 32, 32]);
    assert_eq!(&tiles[95 * 4..96 * 4], &[992, 64, 1024, 96]);
    for n in 96..129 {
        let x = n % 40 * 32;
        let y = n / 40 * 32 + 256;
        current[(y * w + x) * 4] = 0;
    }
    assert_eq!(
        diff(&current, &mut bounds, &mut tiles, &mut motion_height),
        -1,
        "Retina cannot exceed128 sparse tiles"
    );
    current.fill(0);
    assert_eq!(
        diff(&current, &mut bounds, &mut tiles, &mut motion_height),
        -1
    );
    assert_eq!(bounds, [0, 0, 2560, 1600]);
    assert_eq!(motion_height, 1600);
}

/// The largest full picture an encoder may send (codec.c): 45,000 bytes, and with the shipped OpenH264 five frames of
/// the rate plus a quarter for its estimate, where that is more. x264 (CI) keeps to 45,000 at every rate.
fn largest_key(codec: &Codec, bitrate: usize) -> usize {
    match unsafe { ffi::cx_codec_openh264(codec.0) } {
        1 => (bitrate * 5 / 60 * 5 / 4 / 8).max(45_000),
        _ => 45_000,
    }
}

fn full_hd_noise() -> Vec<u8> {
    let mut source = vec![0u8; 1920 * 1080 * 4];
    let mut noise = 17u32;
    for pixel in source.chunks_exact_mut(4) {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        pixel.copy_from_slice(&[noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255]);
    }
    source
}

#[test]
fn row1707_a_weak_links_first_picture_stays_within_45_000_bytes() {
    let source = full_hd_noise();
    let codec = Codec(unsafe { ffi::cx_codec_open(1920, 1080, 8_000_000, 1, 0) });
    assert!(!codec.0.is_null());
    let mut rows = [RowResult::default(); 8];
    // The encoder runs at 8 Mbit/s, the link turns out to be weak, and a new page starts from a full picture. The last
    // round asks once more, whether the one before it was refused or sent at a smaller size.
    for (bitrate, resets) in [(8_000_000, 0), (2_000_000, 255), (2_000_000, 255)] {
        assert_eq!(unsafe { ffi::cx_codec_rate(codec.0, bitrate) }, 0);
        let made = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                source.as_ptr(),
                resets,
                std::ptr::null(),
                0,
                rows.as_mut_ptr(),
            )
        };
        let largest = largest_key(&codec, bitrate as usize);
        assert!(bitrate != 2_000_000 || largest == 45_000);
        // Refused (-2): the page's exact picture goes instead.
        assert!(made == 1 || made == -2 && resets != 0, "{made}");
        assert!(
            made != 1 || rows[0].key != 0 && rows[0].length <= largest,
            "row 1707: first picture at {bitrate}: {}",
            rows[0].length
        );
    }
}

#[test]
fn mp08_native_recovery_keys_fit_the_paced_link_before_any_rate_feedback() {
    let (w, h) = (1920, 1080);
    let source = full_hd_noise();
    let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 8000000, 1, 0) });
    assert!(!codec.0.is_null());
    let largest = largest_key(&codec, 8_000_000);
    for cycle in 0..3 {
        let mut rows = [RowResult::default(); 8];
        assert_eq!(
            unsafe {
                ffi::cx_codec_encode(
                    codec.0,
                    source.as_ptr(),
                    255,
                    std::ptr::null(),
                    0,
                    rows.as_mut_ptr(),
                )
            },
            1
        );
        assert!(rows[0].key != 0 && rows[0].sequence == 1);
        let packet = unsafe { std::slice::from_raw_parts(rows[0].bytes, rows[0].length) };
        let reduced = unsafe { ffi::cx_codec_reduced(codec.0) } == 1;
        assert_eq!(
            sps_size(packet),
            if reduced { (1280, 720) } else { (1920, 1088) },
            "MP-08/MP-10: only admitted motion geometry"
        );
        // x264: twice the 50ms VBV budget leaves headers room without a 300ms key. OpenH264 spends more on a page's first
        // picture, which could not be read otherwise, and slows down with the link (row 1707).
        assert!(
            rows[0].length <= largest,
            "MP-08/MP-10: unpaced recovery key: {}",
            rows[0].length
        );
        // Reduced motion certifies no native pixels; the existing lossless
        // repair must restore every source pixel, including after a reset.
        if reduced {
            let mut bounds = [0; 4];
            unsafe {
                ffi::cx_codec_repair_bounds(
                    codec.0,
                    source.as_ptr(),
                    std::ptr::null(),
                    255,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    bounds.as_mut_ptr(),
                );
            }
            assert_eq!(bounds, [0, 0, w as i32, h as i32]);
            if cycle == 0 {
                use base64::{engine::general_purpose::STANDARD, Engine};
                let plan = super::exact::ExactPlan {
                    pixels: source.clone(),
                    tiles: Vec::new(),
                    rectangles: (0..h)
                        .step_by(128)
                        .map(|y| [0, y as i32, w as i32, (y + 128).min(h) as i32])
                        .collect(),
                    w: w as i32,
                    h: h as i32,
                    patch: false,
                    repair_only: true,
                    revision: Some(1),
                    started: 0.,
                };
                let repair = plan.finish().unwrap();
                let mut restored = vec![0; w * h * 3];
                let mut bytes = 0;
                for tile in repair["repair_tiles"].as_array().unwrap() {
                    let data = STANDARD
                        .decode(tile["data_base64"].as_str().unwrap())
                        .unwrap();
                    bytes += data.len();
                    let (tw, th, rgb) = webp_rgb(&data);
                    let y = tile["y"].as_u64().unwrap() as usize;
                    assert_eq!(tw as usize, w);
                    assert_eq!(th as u64, tile["height"].as_u64().unwrap());
                    restored[y * w * 3..(y + th as usize) * w * 3].copy_from_slice(&rgb);
                }
                for (source, exact) in source.chunks_exact(4).zip(restored.chunks_exact(3)) {
                    assert_eq!(exact, &[source[2], source[1], source[0]]);
                }
                println!("MP-08/MP-10 noise repair: {bytes} lossless bytes, every native RGB pixel restored");
            }
        }
    }
}

/// Coded luma size from the first SPS of an Annex B baseline packet.
fn sps_size(packet: &[u8]) -> (u32, u32) {
    let start = packet
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 7)
        .expect("SPS")
        + 4;
    let mut rbsp = Vec::new();
    for &byte in &packet[start..start + 32] {
        if byte == 3 && rbsp.ends_with(&[0, 0]) {
            continue;
        }
        rbsp.push(byte);
    }
    struct Bits<'a> {
        bytes: &'a [u8],
        bit: usize,
    }
    impl Bits<'_> {
        fn read(&mut self, n: usize) -> u32 {
            let mut value = 0;
            for _ in 0..n {
                value = value << 1 | (self.bytes[self.bit / 8] >> (7 - self.bit % 8) & 1) as u32;
                self.bit += 1;
            }
            value
        }
        fn golomb(&mut self) -> u32 {
            let mut zeros = 0;
            while self.read(1) == 0 {
                zeros += 1;
            }
            (1 << zeros) - 1 + self.read(zeros)
        }
    }
    let mut bits = Bits {
        bytes: &rbsp,
        bit: 24,
    };
    bits.golomb(); // sps id
    bits.golomb(); // log2_max_frame_num
    if bits.golomb() == 0 {
        bits.golomb();
    } // log2_max_pic_order_cnt_lsb
    bits.golomb(); // max_num_ref_frames
    bits.read(1);
    let (width, height) = (bits.golomb() + 1, bits.golomb() + 1);
    (width * 16, height * 16)
}

#[test]
fn mp08_contention_fallback_motion_encodes_the_client_admitted_reduced_geometry() {
    // MP-08/MP-10: native resolution unless the contention fallback is open.
    for (w, h, native) in [(1920, 1080, (1920, 1088)), (2560, 1600, (2560, 1600))] {
        let source = vec![255u8; w * h * 4];
        let codec = open_codec(w as i32, h as i32, 8000000, 1, 0);
        let mut results = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                source.as_ptr(),
                255,
                std::ptr::null(),
                0,
                results.as_mut_ptr(),
            )
        };
        assert_eq!(count, 1);
        let packet = unsafe { std::slice::from_raw_parts(results[0].bytes, results[0].length) };
        assert_eq!(
            sps_size(packet),
            native,
            "default motion keeps native detail"
        );
    }
    let encode = |w: usize, h: usize, rows: i32, regions: &[Rect]| {
        let source = vec![255u8; w * h * 4];
        let codec = open_codec(w as i32, h as i32, 8000000, rows, 1);
        let mut results = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                source.as_ptr(),
                255,
                regions.as_ptr(),
                regions.len(),
                results.as_mut_ptr(),
            )
        };
        assert_eq!(count, rows);
        // A render node whose h264_vaapi init failed encodes software and
        // takes the fallback geometry; only working hardware stays native.
        if unsafe { ffi::cx_codec_backend(codec.0) } == 1 {
            return None;
        }
        let packet = unsafe { std::slice::from_raw_parts(results[0].bytes, results[0].length) };
        let mut bounds = [0; 4];
        unsafe {
            ffi::cx_codec_repair_bounds(
                codec.0,
                source.as_ptr(),
                std::ptr::null(),
                255,
                0,
                0,
                128,
                128,
                bounds.as_mut_ptr(),
            );
        }
        if w > 1280 && regions.is_empty() && rows == 1 {
            let mut edge = [0; 4];
            unsafe {
                ffi::cx_codec_repair_bounds(
                    codec.0,
                    source.as_ptr(),
                    std::ptr::null(),
                    255,
                    w as i32 - 128,
                    h as i32 - 128,
                    128,
                    128,
                    edge.as_mut_ptr(),
                );
            }
            assert_eq!(
                edge,
                [w as i32 - 128, h as i32 - 128, w as i32, h as i32],
                "scaled video cannot certify even the last native tile"
            );
        }
        Some((sps_size(packet), bounds))
    };
    let Some((size, bounds)) = encode(1920, 1080, 1, &[]) else {
        return;
    };
    assert_eq!(size, (1280, 720), "1080p whole-frame motion is 720p");
    assert_eq!(
        bounds,
        [0, 0, 128, 128],
        "a client-scaled frame certifies nothing"
    );
    assert_eq!(
        encode(2560, 1600, 1, &[]).unwrap().0,
        (1280, 800),
        "Retina motion is CSS size"
    );
    let (size, bounds) = encode(1280, 800, 1, &[]).unwrap();
    assert_eq!(size, (1280, 800));
    assert!(bounds[0] >= bounds[2], "native white remains certified");
    let protected = [Rect {
        left: 100,
        top: 100,
        right: 200,
        bottom: 200,
    }];
    assert_eq!(
        encode(1920, 1080, 1, &protected).unwrap().0,
        (1920, 1088),
        "protected motion stays native"
    );
    assert_eq!(
        encode(1920, 1080, 8, &[]).unwrap().0 .0,
        1920,
        "stripes stay native"
    );
}

fn webp_rgb(data: &[u8]) -> (i32, i32, Vec<u8>) {
    let (mut width, mut height) = (0, 0);
    let pixels = unsafe { ffi::WebPDecodeRGB(data.as_ptr(), data.len(), &mut width, &mut height) };
    assert!(!pixels.is_null());
    let rgb = unsafe { std::slice::from_raw_parts(pixels, (width * height * 3) as usize) }.to_vec();
    unsafe { ffi::cx_webp_free(pixels) };
    (width, height, rgb)
}
#[test]
fn mp08_lossless_webp_regions_decode_rgb_exact_at_both_repair_efforts() {
    let (w, h) = (300usize, 70usize);
    let mut pixels = vec![0u8; w * h * 4];
    for (i, p) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % w, i / w);
        p.copy_from_slice(&[(x * 7 + y) as u8, (y * 13) as u8, (x ^ y) as u8, 0x5a]);
    }
    // MP-08/MP-10/MP-11: both repair effort levels preserve every RGB value
    // and reject clips outside the admitted raster.
    for effort in [0, 25, 50] {
        let bytes = raster::webp(&pixels, w * 4, [17, 9, 251, 53], 1, effort).unwrap();
        let (width, height, rgb) = webp_rgb(&bytes);
        assert_eq!((width, height), (251, 53));
        for y in 0..53 {
            for x in 0..251 {
                let p = &pixels[((y + 9) * w + x + 17) * 4..][..4];
                assert_eq!(&rgb[(y * 251 + x) * 3..][..3], &[p[2], p[1], p[0]]);
            }
        }
        assert!(raster::webp(&pixels, w * 4, [290, 0, 11, 1], 1, effort).is_err());
        assert!(raster::webp(&pixels, w * 4, [0, 69, 1, 2], 1, effort).is_err());
    }
}
#[test]
fn mp08_repair_strips_encode_at_the_low_lossless_effort() {
    use super::exact::ExactPlan;
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (w, h) = (300usize, 70usize);
    let mut pixels = vec![0u8; w * h * 4];
    for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        *p = [(x * 7 + y) as u8, (y * 13) as u8, (x ^ y) as u8, 0x5a];
    }
    let rect = [0, 0, w as i32, h as i32];
    let (low, high) = (
        raster::webp(&pixels, w * 4, rect, 1, 0).unwrap(),
        raster::webp(&pixels, w * 4, rect, 1, 50).unwrap(),
    );
    assert_ne!(low, high);
    let plan = ExactPlan {
        pixels,
        tiles: Vec::new(),
        rectangles: vec![[0, 0, w as i32, h as i32]],
        w: w as i32,
        h: h as i32,
        patch: false,
        repair_only: true,
        revision: None,
        started: 0.,
    };
    // MP-08/MP-10: every full repair pays this encode, so it stays cheap.
    let value = plan.finish().unwrap();
    let tile = &value["repair_tiles"][0];
    let data = STANDARD
        .decode(tile["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(data, low);
}
#[test]
fn mp08_scroll_plan_proves_moves_fixed_cells_and_exposed_rows() {
    let (w, h, dy) = (1280i32, 800i32, -37i32);
    let row = |y: i32| -> Vec<u8> {
        (0..w)
            .flat_map(|x| {
                let v = ((x * 31 + y * 17) ^ y.wrapping_mul(y)) as u8;
                [v, v.wrapping_add(y as u8), (x / 5 + y / 256 * 77) as u8, 0]
            })
            .collect()
    };
    let document = |offset: i32| -> Vec<u8> { (0..h).flat_map(|y| row(y + offset)).collect() };
    let base = document(0);
    let mut current = document(-dy);
    // A fixed (unscrolled) element and one changed cell elsewhere.
    for y in 10..42 {
        let at = ((y * w + 1200) * 4) as usize;
        current[at..at + 64 * 4].copy_from_slice(&base[at..at + 64 * 4]);
    }
    let changed = ((400 * w + 70) * 4) as usize;
    current[changed] ^= 0xff;
    let mut out = [0i32; 4 + 128 * 4];
    assert_eq!(
        unsafe { ffi::cx_shift_plan(current.as_ptr(), base.as_ptr(), w, h, out.as_mut_ptr()) },
        1
    );
    assert_eq!(out[0], dy);
    let (moves, dirty) = (out[1] as usize, out[2] as usize);
    let rects = |start: usize, count: usize| {
        out[start..start + count * 4]
            .chunks_exact(4)
            .map(|r| [r[0], r[1], r[2], r[3]])
            .collect::<Vec<_>>()
    };
    let (moves, dirty) = (rects(4, moves), rects(4 + moves * 4, dirty));
    // Reconstruct the viewer: unchanged base, then moves from one snapshot,
    // then exact residuals from the current raster. Must equal `current`.
    let mut viewer = base.clone();
    for [x, y, rw, rh] in &moves {
        for r in 0..*rh {
            let (dst, src) = (((y + r) * w + x) * 4, ((y + r - dy) * w + x) * 4);
            viewer[dst as usize..(dst + rw * 4) as usize]
                .copy_from_slice(&base[src as usize..(src + rw * 4) as usize]);
        }
    }
    let mut residual = 0;
    for [x, y, rw, rh] in &dirty {
        assert!(rw * rh <= 2560 * 256);
        residual += rw * rh;
        for r in 0..*rh {
            let at = (((y + r) * w + x) * 4) as usize;
            viewer[at..at + (*rw * 4) as usize]
                .copy_from_slice(&current[at..at + (*rw * 4) as usize]);
        }
    }
    assert!(
        viewer == current,
        "MP-08: scroll plan did not reconstruct the exact raster"
    );
    assert_eq!(residual, out[3]);
    // Exposed rows plus the changed cell, not the whole frame.
    assert!(residual < w * (-dy) + 64 * 64 * 2, "residual {residual}");
    // Unrelated rasters produce no plan.
    let noise: Vec<u8> = (0..w * h * 4)
        .map(|i| (i.wrapping_mul(2654435761u32 as i32) >> 7) as u8)
        .collect();
    assert_eq!(
        unsafe { ffi::cx_shift_plan(noise.as_ptr(), base.as_ptr(), w, h, out.as_mut_ptr()) },
        0
    );
}
#[test]
fn mp08_committed_canvas_plan_reencodes_only_changed_cells_without_a_scroll() {
    let (w, h) = (1280i32, 800i32);
    // Pseudo-random (non-periodic) rows: no vertical offset can match.
    let mut state = 0x2545F491u32;
    let base: Vec<u8> = (0..w * h * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    let mut current = base.clone();
    for y in 300..320 {
        for x in 500..540 {
            current[((y * w + x) * 4) as usize] ^= 0x5a;
        }
    }
    let mut out = [0i32; 4 + 128 * 4];
    assert_eq!(
        unsafe { ffi::cx_shift_plan(current.as_ptr(), base.as_ptr(), w, h, out.as_mut_ptr()) },
        1
    );
    assert_eq!((out[0], out[1]), (0, 0), "static plan: no offset, no moves");
    let dirty: Vec<[i32; 4]> = out[4..4 + out[2] as usize * 4]
        .chunks_exact(4)
        .map(|r| [r[0], r[1], r[2], r[3]])
        .collect();
    let mut viewer = base.clone();
    for [x, y, rw, rh] in &dirty {
        for r in 0..*rh {
            let at = (((y + r) * w + x) * 4) as usize;
            viewer[at..at + (*rw * 4) as usize]
                .copy_from_slice(&current[at..at + (*rw * 4) as usize]);
        }
    }
    assert!(viewer == current);
    assert!(
        out[3] <= 2 * 64 * 20 + 600,
        "only the two touched cell columns: {}",
        out[3]
    );
    assert_eq!(
        unsafe { ffi::cx_shift_plan(base.as_ptr(), base.as_ptr(), w, h, out.as_mut_ptr()) },
        0,
        "nothing to send"
    );
}
#[test]
fn mp11_protected_retina_rows_keep_the_mask_black_at_the_paced_rate() {
    // MP-08/MP-11: dense detail starves a 1.5-frame VBV (x264 emergency QPs);
    // masked macroblocks used to decode grey, fail output_safe and drop
    // every frame.
    let (w, h) = (2560usize, 1600usize);
    let regions = [
        Rect {
            left: 1001,
            top: 403,
            right: 1137,
            bottom: 447,
        },
        Rect {
            left: 90,
            top: 603,
            right: 333,
            bottom: 640,
        },
    ];
    for row_count in [1, 8] {
        let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 8000000, row_count, 0) });
        assert!(!codec.0.is_null());
        for frame in 0..6 {
            // Dense text-like strokes on white, scrolled each frame.
            let source: Vec<u8> = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let yy = y + frame * 37;
                    let mut k = ((x / 3) as u32).wrapping_mul(2654435761)
                        ^ ((yy / 3) as u32).wrapping_mul(40503);
                    k ^= k >> 15;
                    let ink = yy % 26 < 16 && k % 3 == 0;
                    if ink {
                        [30, 40, if k & 64 != 0 { 200 } else { 35 }, 255]
                    } else {
                        [250, 248, 245, 255]
                    }
                })
                .collect();
            let mut rows = [RowResult::default(); 8];
            let count = unsafe {
                ffi::cx_codec_encode(
                    codec.0,
                    source.as_ptr(),
                    if frame == 0 { 255 } else { 0 },
                    regions.as_ptr(),
                    regions.len(),
                    rows.as_mut_ptr(),
                )
            };
            assert!(
                count >= 0,
                "protected rows={row_count} frame={frame} dropped ({count})"
            );
            let bytes: usize = rows[..count as usize].iter().map(|row| row.length).sum();
            assert!(
                bytes <= 1024 * 1024 - 4096,
                "MP-08/MP-10/MP-11 protected aggregate leaves room for packet headers: {bytes}"
            );
        }
    }
}

#[test]
fn mp08_native_codec_prefers_runtime_openh264_and_keeps_x264_optional() {
    // Owner 2026-10-09: OpenH264 is the default encoder, x264 an opt-in; both
    // load at runtime. A configured OpenH264 binary must be the one in use.
    let codec = Codec(unsafe { ffi::cx_codec_open(64, 64, 1_000_000, 1, 0) });
    assert!(!codec.0.is_null(), "MP-10: a runtime codec must load");
    let x264 =
        std::env::var("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER").as_deref() == Ok("libx264");
    if std::env::var_os("CHARIOX_BROWSER_DISPLAY_OPENH264").is_some() {
        assert_eq!(unsafe { ffi::cx_codec_openh264(codec.0) } == 1, !x264);
    }
}

/// Scalar definition of the rate model's input: gradient activity of the 16x16 luma blocks that differ
/// from the previous input, and the previous luma those blocks leave behind.
fn reference_activity(
    y: &[u8],
    stride: usize,
    previous: &mut [u8],
    compare: bool,
    width: usize,
    height: usize,
) -> (f64, i32) {
    let (mut total, mut changed) = (0f64, 0);
    for my in 0..height / 16 {
        for mx in 0..width / 16 {
            let at = |buffer: usize, row: usize| (my * 16 + row) * buffer + mx * 16;
            let differs = !compare
                || (0..16).any(|r| y[at(stride, r)..][..16] != previous[at(width, r)..][..16]);
            if !differs {
                continue;
            }
            let mut sum = 64i32;
            for r in 0..16 {
                let row = &y[at(stride, r)..][..16];
                for x in 1..16 {
                    sum += (row[x] as i32 - row[x - 1] as i32).abs();
                }
                if r > 0 {
                    let above = &y[at(stride, r - 1)..][..16];
                    for x in 0..16 {
                        sum += (row[x] as i32 - above[x] as i32).abs();
                    }
                }
            }
            total += sum as f64;
            changed += 1;
            for r in 0..16 {
                let (from, to) = (at(stride, r), at(width, r));
                previous[to..to + 16].copy_from_slice(&y[from..from + 16]);
            }
        }
    }
    (total, changed)
}

#[test]
fn mp08_openh264_activity_pass_matches_the_scalar_definition_and_keeps_the_previous_luma() {
    // Deterministic pseudo-random scroll-like frames: some blocks repeat, some shift, some change.
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for (width, height, stride) in [(64usize, 48usize, 64usize), (1264, 708, 1280), (48, 40, 48)] {
        let mut previous_c = vec![0u8; width * height];
        let mut previous_ref = vec![0u8; width * height];
        let mut frame = vec![0u8; stride * height];
        for n in 0..6 {
            for (index, value) in frame.iter_mut().enumerate() {
                // Rows past the macroblock grid and the stride padding stay constant: never read.
                let block_row = index / stride / 16;
                if n == 0 || (block_row + n) % 3 != 0 {
                    *value = (next() >> 24) as u8;
                }
            }
            let compare = n > 0;
            let (expected, expected_changed) =
                reference_activity(&frame, stride, &mut previous_ref, compare, width, height);
            let mut changed = 0i32;
            let got = unsafe {
                ffi::cx_openh264_activity(
                    frame.as_ptr(),
                    stride as i32,
                    previous_c.as_mut_ptr(),
                    compare as i32,
                    width as i32,
                    height as i32,
                    &mut changed,
                )
            };
            assert_eq!(got, expected, "{width}x{height} frame {n}");
            assert_eq!(changed, expected_changed, "{width}x{height} frame {n}");
            // The covered luma area of `previous` matches; unchanged blocks keep the earlier copy.
            let covered = |buffer: &[u8]| -> Vec<u8> {
                (0..height / 16 * 16)
                    .flat_map(|row| buffer[row * width..][..width / 16 * 16].to_vec())
                    .collect()
            };
            assert_eq!(covered(&previous_c), covered(&previous_ref));
        }
    }
}

#[test]
fn mp08_openh264_slice_threads_follow_frame_size_not_core_count() {
    let threads = |w, h, limit| unsafe { ffi::cx_openh264_slice_threads(w, h, limit) };
    // Quiet-host measurement: sliced threads only add CPU below ~3 MP and never shorten these frames.
    for (w, h) in [(1264, 708), (1280, 720), (1280, 800), (1920, 1080)] {
        assert_eq!(threads(w, h, 4), 1, "{w}x{h}");
    }
    for (w, h) in [(2528, 1416), (2560, 1600)] {
        assert_eq!(threads(w, h, 4), 2, "{w}x{h}");
    }
    assert_eq!(threads(2560, 1600, 1), 1, "a single core never slices");
    assert_eq!(threads(2560, 1600, 0), 1);
}
/// MP-11: encode `frames` where each delta draws a new black square on white
/// and report (guard decodes per frame, repair bounds covering the last frame).
fn guard_decodes(rows: i32, unprotected: bool, regions: &[Rect]) -> Option<(Vec<u64>, [i32; 4])> {
    let codec = Codec(unsafe { ffi::cx_codec_open(128, 128, 8000000, rows, 0) });
    assert!(!codec.0.is_null());
    if unsafe { ffi::cx_codec_openh264(codec.0) } != 1 {
        return None; // x264 rows keep no guard decoder for unprotected frames
    }
    let mut raw = vec![255; 128 * 128 * 4];
    let (mut decodes, mut last) = (Vec::new(), 0);
    for n in 0..4 {
        if n > 0 {
            for y in 0..16 * n {
                for x in 0..16 {
                    raw[(y * 128 + x) * 4..(y * 128 + x) * 4 + 3].fill(0);
                }
            }
        }
        let mut output = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_unprotected(codec.0, unprotected as i32);
            ffi::cx_codec_encode(
                codec.0,
                raw.as_ptr(),
                if n == 0 { 255 } else { 0 },
                regions.as_ptr(),
                regions.len(),
                output.as_mut_ptr(),
            )
        };
        assert!(count > 0);
        let total = unsafe { ffi::cx_codec_guard_decodes(codec.0) };
        decodes.push(total - last);
        last = total;
    }
    let mut bounds = [0; 4];
    unsafe {
        ffi::cx_codec_repair_bounds(
            codec.0,
            raw.as_ptr(),
            std::ptr::null(),
            255,
            0,
            0,
            128,
            128,
            bounds.as_mut_ptr(),
        );
    }
    Some((decodes, bounds))
}
#[test]
fn mp11_guard_decode_is_skipped_only_for_proven_unprotected_delta_frames() {
    let field = [Rect {
        left: 36,
        top: 20,
        right: 70,
        bottom: 48,
    }];
    for rows in [1, 8] {
        let Some((unprotected, bounds)) = guard_decodes(rows, true, &[]) else {
            return;
        };
        assert!(
            unprotected[0] > 0,
            "the IDR always resynchronises the decoder"
        );
        assert_eq!(
            &unprotected[1..],
            [0, 0, 0],
            "proven unprotected deltas skip the decode"
        );
        assert!(
            bounds[0] < bounds[2],
            "a skipped decode certifies no pixel as exact"
        );
        let (unknown, bounds) = guard_decodes(rows, false, &[]).unwrap();
        assert!(
            unknown.iter().all(|n| *n > 0),
            "unknown state decodes every packet"
        );
        assert!(bounds[0] >= bounds[2], "decoded white and black stay exact");
        let (protected, _) = guard_decodes(rows, false, &field).unwrap();
        assert!(
            protected.iter().all(|n| *n > 0),
            "protected frames decode every packet"
        );
        let (claimed, _) = guard_decodes(rows, true, &field).unwrap();
        assert!(
            claimed.iter().all(|n| *n > 0),
            "an unprotected claim cannot override masks"
        );
    }
}
#[test]
fn mp11_held_readback_blocks_instead_of_spinning_on_damage() {
    use std::time::Duration;
    // Two leased frames in flight, new damage, a free slot: the readback is held
    // until credit arrives, so the poll must sleep (credit and retire fds wake it).
    for elapsed in [Duration::ZERO, Duration::from_millis(5)] {
        let wait = super::worker::poll_timeout(true, true, true, true, elapsed);
        assert!(wait >= 1, "MP-11: a held readback polls with {wait}ms");
    }
    assert_eq!(
        super::worker::poll_timeout(true, true, false, true, Duration::from_millis(5)),
        0,
        "an unheld dirty readback still goes at once"
    );
}

#[test]
fn mp08_v4l2m2m_hardware_backend_contract_and_fallback_diagnostics() {
    let report = unsafe { std::ffi::CStr::from_ptr(ffi::cx_codec_probe_report()) }
        .to_string_lossy()
        .into_owned();
    let v4l2_available = unsafe { ffi::cx_codec_v4l2m2m_encoder_available() };
    assert!(
        v4l2_available == 0 || v4l2_available == 1,
        "unexpected v4l2m2m availability: {v4l2_available}"
    );
    assert_eq!(
        report.contains("h264_v4l2m2m"),
        v4l2_available == 1,
        "probe report hw list must reflect h264_v4l2m2m availability: {report}"
    );

    let whole = Codec(unsafe { ffi::cx_codec_open(320, 240, 800_000, 1, 0) });
    assert!(!whole.0.is_null());
    let backend = unsafe { ffi::cx_codec_backend(whole.0) };
    let hw_backend = unsafe { ffi::cx_codec_hardware_backend(whole.0) };
    match backend {
        1 => assert!(
            hw_backend == 1 || hw_backend == 2,
            "active hardware backend must report VAAPI (1) or V4L2 M2M (2), got {hw_backend}"
        ),
        2 => {
            assert_eq!(hw_backend, 0, "fallback must report no active hardware");
            let diagnostic = unsafe { std::ffi::CStr::from_ptr(ffi::cx_codec_diagnostic(whole.0)) }
                .to_string_lossy();
            assert!(
                !diagnostic.is_empty(),
                "fallback must preserve hardware probe diagnostics"
            );
        }
        0 => assert_eq!(hw_backend, 0),
        other => panic!("unexpected cx_codec_backend value: {other}"),
    }

    // V4L2 M2M is whole-frame only; stripe sessions never activate hw_backend == 2.
    let stripes = Codec(unsafe { ffi::cx_codec_open(320, 240, 800_000, 8, 0) });
    assert!(!stripes.0.is_null());
    assert_ne!(
        unsafe { ffi::cx_codec_hardware_backend(stripes.0) },
        2,
        "stripe mode must not select whole-frame V4L2 M2M hardware"
    );
}

#[derive(Clone)]
enum MockV4l2Packet {
    Eagain,
    Error(i32),
    Data {
        bytes: Vec<u8>,
        pts: i64,
        key_flag: bool,
    },
}

struct MockV4l2Driver {
    sent: Vec<(i64, bool)>,
    responses: std::collections::VecDeque<MockV4l2Packet>,
}

unsafe extern "C" fn mock_v4l2_send(
    ctx: *mut std::ffi::c_void,
    frame: *const std::ffi::c_void,
) -> i32 {
    let driver = &mut *(ctx as *mut MockV4l2Driver);
    let pts = ffi::cx_codec_test_frame_pts(frame);
    let is_key = ffi::cx_codec_test_frame_is_key(frame) != 0;
    driver.sent.push((pts, is_key));
    0
}

unsafe extern "C" fn mock_v4l2_recv(ctx: *mut std::ffi::c_void, pkt: *mut std::ffi::c_void) -> i32 {
    let driver = &mut *(ctx as *mut MockV4l2Driver);
    match driver
        .responses
        .pop_front()
        .unwrap_or(MockV4l2Packet::Eagain)
    {
        MockV4l2Packet::Eagain => ffi::cx_codec_test_eagain_code(),
        MockV4l2Packet::Error(code) => code,
        MockV4l2Packet::Data {
            bytes,
            pts,
            key_flag,
        } => {
            if ffi::cx_codec_test_fill_packet(
                pkt,
                bytes.as_ptr(),
                bytes.len(),
                pts,
                if key_flag { 1 } else { 0 },
            ) < 0
            {
                ffi::cx_codec_test_eio_code()
            } else {
                0
            }
        }
    }
}

fn split_annexb_nals(bitstream: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < bitstream.len() {
        if bitstream[i] == 0 && bitstream[i + 1] == 0 && bitstream[i + 2] == 1 {
            starts.push((i, 3usize));
            i += 3;
        } else if i + 4 < bitstream.len()
            && bitstream[i] == 0
            && bitstream[i + 1] == 0
            && bitstream[i + 2] == 0
            && bitstream[i + 3] == 1
        {
            starts.push((i, 4usize));
            i += 4;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for idx in 0..starts.len() {
        let (pos, sc) = starts[idx];
        let end = starts
            .get(idx + 1)
            .map(|(p, _)| *p)
            .unwrap_or(bitstream.len());
        let nal_type = bitstream[pos + sc] & 0x1f;
        out.push((nal_type, bitstream[pos..end].to_vec()));
    }
    out
}

fn make_solid_frame_with_black_box(w: usize, h: usize, bg: [u8; 4], box_rect: Rect) -> Vec<u8> {
    let mut pixels = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let inside = (x as i32) >= box_rect.left
                && (x as i32) < box_rect.right
                && (y as i32) >= box_rect.top
                && (y as i32) < box_rect.bottom;
            let p = &mut pixels[(y * w + x) * 4..(y * w + x + 1) * 4];
            if inside {
                p.copy_from_slice(&[0, 0, 0, 255]);
            } else {
                p.copy_from_slice(&bg);
            }
        }
    }
    pixels
}

fn encode_reference_h264_stream(
    w: usize,
    h: usize,
    frames: &[(&[u8], &[Rect])],
) -> Vec<(Vec<u8>, bool)> {
    let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 800_000, 1, 0) });
    assert!(!codec.0.is_null());
    let mut out = Vec::new();
    for (idx, (pixels, regions)) in frames.iter().enumerate() {
        let mut results = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                pixels.as_ptr(),
                if idx == 0 { 255 } else { 0 },
                regions.as_ptr(),
                regions.len(),
                results.as_mut_ptr(),
            )
        };
        assert_eq!(count, 1, "reference encode frame {idx} failed: {count}");
        let r = results[0];
        let bytes = unsafe { std::slice::from_raw_parts(r.bytes, r.length) }.to_vec();
        out.push((bytes, r.key != 0));
    }
    out
}

#[test]
fn mp08_v4l2m2m_preserves_encoder_across_eagain_assembles_separate_headers_and_associates_frames() {
    let (w, h) = (320usize, 240usize);
    let r0 = Rect {
        left: 16,
        top: 16,
        right: 64,
        bottom: 64,
    };
    let r1 = Rect {
        left: 160,
        top: 112,
        right: 208,
        bottom: 160,
    };
    let r2 = Rect {
        left: 80,
        top: 144,
        right: 128,
        bottom: 192,
    };
    let f0 = make_solid_frame_with_black_box(w, h, [220, 220, 220, 255], r0);
    let f1 = make_solid_frame_with_black_box(w, h, [200, 210, 230, 255], r1);
    let f2 = make_solid_frame_with_black_box(w, h, [180, 220, 200, 255], r2);
    let f3 = make_solid_frame_with_black_box(w, h, [190, 190, 210, 255], r2);

    // Generate genuine decodable H.264 Annex B packets from the real bundled encoder,
    // then split frame 0 into separate SPS/PPS header packet(s) and an IDR slice packet
    // to match FFmpeg 7.1.6 V4L2_MPEG_VIDEO_HEADER_MODE_SEPARATE behavior.
    let encoded = encode_reference_h264_stream(
        w,
        h,
        &[(&f0, &[r0]), (&f1, &[r1]), (&f2, &[r2]), (&f3, &[r2])],
    );
    assert!(encoded[0].1, "frame 0 must be a keyframe");
    let nals0 = split_annexb_nals(&encoded[0].0);
    let mut header_bytes = Vec::new();
    let mut idr_bytes = Vec::new();
    for (nal_type, bytes) in &nals0 {
        if *nal_type == 7 || *nal_type == 8 || *nal_type == 6 || *nal_type == 9 {
            header_bytes.extend_from_slice(bytes);
        } else {
            idr_bytes.extend_from_slice(bytes);
        }
    }
    assert!(!header_bytes.is_empty(), "frame 0 must contain SPS/PPS");
    assert!(!idr_bytes.is_empty(), "frame 0 must contain IDR slice");

    // Scenario A: Frame 0 gets separate SPS/PPS followed by EAGAIN startup delay;
    // Frame 1 receives Frame 0's IDR slice (even with key_flag=false — detected via NAL 5);
    // Frames 2 & 3 receive Frames 1 & 2 deltas with their respective submitted-frame regions.
    let mut driver = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::from([
            // Call 0: driver emits header-only SPS/PPS, then EAGAIN before picture is ready.
            MockV4l2Packet::Data {
                bytes: header_bytes.clone(),
                pts: 0,
                key_flag: false,
            },
            MockV4l2Packet::Eagain,
            // Call 1: driver emits Frame 0's IDR slice (pts=0); must be assembled with cached header
            // and checked against Frame 0's mask r0 (NOT Frame 1's mask r1!).
            MockV4l2Packet::Data {
                bytes: idr_bytes.clone(),
                pts: 0,
                key_flag: false,
            },
            // Call 2: driver emits Frame 1's delta (pts=1), checked against r1.
            MockV4l2Packet::Data {
                bytes: encoded[1].0.clone(),
                pts: 1,
                key_flag: false,
            },
            // Call 3: driver emits Frame 2's delta (pts=2), checked against r2, leaving f3 pending.
            MockV4l2Packet::Data {
                bytes: encoded[2].0.clone(),
                pts: 2,
                key_flag: false,
            },
            // Idle drain tick 1 (no new changed capture): driver still busy (EAGAIN).
            MockV4l2Packet::Eagain,
            // Idle drain tick 2 (no new changed capture): driver finishes f3 (pts=3).
            MockV4l2Packet::Data {
                bytes: encoded[3].0.clone(),
                pts: 3,
                key_flag: false,
            },
        ]),
    });

    let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 800_000, 1, 0) });
    assert!(!codec.0.is_null());
    let attached = unsafe {
        ffi::cx_codec_test_attach_v4l2(
            codec.0,
            mock_v4l2_send,
            mock_v4l2_recv,
            (&mut *driver as *mut MockV4l2Driver).cast(),
            1,
        )
    };
    assert_eq!(attached, 0);
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);

    let mut results = [RowResult::default(); 8];
    // Call 0 -> EAGAIN warmup: 0 rows emitted, hardware stays active (no software fallback).
    let n0 = unsafe { ffi::cx_codec_encode(codec.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) };
    assert_eq!(n0, 0, "EAGAIN warmup must return 0 rows, not fail");
    assert_eq!(
        unsafe { ffi::cx_codec_hardware_backend(codec.0) },
        2,
        "EAGAIN must preserve native-v4l2m2m hardware backend"
    );

    // Call 1 -> submits frame 1 (non-key), receives assembled SPS+PPS+IDR for pts=0!
    let n1 = unsafe { ffi::cx_codec_encode(codec.0, f1.as_ptr(), 0, &r1, 1, results.as_mut_ptr()) };
    assert_eq!(
        n1, 1,
        "assembled separate header + IDR must pass output_safe()"
    );
    assert_eq!(results[0].key, 1);
    assert_eq!(results[0].sequence, 1);
    assert_eq!(results[0].reference, 0);
    assert_eq!(
        results[0].length,
        header_bytes.len() + idr_bytes.len(),
        "output unit must prepend separate SPS/PPS onto IDR slice"
    );
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);

    // Call 2 -> receives delta pts=1, verified against r1.
    let n2 = unsafe { ffi::cx_codec_encode(codec.0, f2.as_ptr(), 0, &r2, 1, results.as_mut_ptr()) };
    assert_eq!(n2, 1);
    assert_eq!(results[0].key, 0);
    assert_eq!(results[0].sequence, 2);
    assert_eq!(results[0].reference, 1);
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);

    // Call 3 -> receives delta pts=2, verified against r2; f3 (pts=3) remains pending!
    let n3 = unsafe { ffi::cx_codec_encode(codec.0, f3.as_ptr(), 0, &r2, 1, results.as_mut_ptr()) };
    assert_eq!(n3, 1);
    assert_eq!(results[0].key, 0);
    assert_eq!(results[0].sequence, 3);
    assert_eq!(results[0].reference, 2);
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);
    assert_eq!(
        unsafe { ffi::cx_codec_pending_hardware(codec.0) },
        1,
        "f3 must remain pending for idle drain after capture stops changing"
    );

    // Idle drain tick 1 (unchanged f3/r2): EAGAIN keeps hardware active without submitting a duplicate frame.
    let n_idle_1 =
        unsafe { ffi::cx_codec_encode(codec.0, f3.as_ptr(), 0, &r2, 1, results.as_mut_ptr()) };
    assert_eq!(n_idle_1, 0, "idle drain EAGAIN must return 0 rows");
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);
    assert_eq!(unsafe { ffi::cx_codec_pending_hardware(codec.0) }, 1);
    assert_eq!(
        driver.sent.len(),
        4,
        "idle drain must not re-submit duplicate input frames"
    );

    // Idle drain tick 2 (unchanged f3/r2): driver produces f3 (pts=3), checked against preserved r2,
    // and cx_codec_pending_hardware clears to 0 once the queue is empty.
    let n_idle_2 =
        unsafe { ffi::cx_codec_encode(codec.0, f3.as_ptr(), 0, &r2, 1, results.as_mut_ptr()) };
    assert_eq!(
        n_idle_2, 1,
        "idle drain must deliver final pending picture with no subsequent changed capture"
    );
    assert_eq!(results[0].key, 0);
    assert_eq!(results[0].sequence, 4);
    assert_eq!(results[0].reference, 3);
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec.0) }, 2);
    assert_eq!(
        unsafe { ffi::cx_codec_pending_hardware(codec.0) },
        0,
        "pending_hardware must clear once final pending picture is drained"
    );

    // Verify submitted PTS/key sequence: only frame 0 requested an IDR, and idle drains sent 0 duplicates!
    assert_eq!(
        driver.sent,
        vec![(0, true), (1, false), (2, false), (3, false)]
    );

    // Scenario B: Same-call separate SPS packet + PPS packet + IDR packet (no EAGAIN).
    let sps = nals0.iter().find(|(t, _)| *t == 7).unwrap().1.clone();
    let pps = nals0.iter().find(|(t, _)| *t == 8).unwrap().1.clone();
    let mut driver_b = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::from([
            MockV4l2Packet::Data {
                bytes: sps.clone(),
                pts: 0,
                key_flag: false,
            },
            MockV4l2Packet::Data {
                bytes: pps.clone(),
                pts: 0,
                key_flag: false,
            },
            MockV4l2Packet::Data {
                bytes: idr_bytes.clone(),
                pts: 0,
                key_flag: false,
            },
        ]),
    });
    let codec_b = open_codec(w as i32, h as i32, 800_000, 1, 0);
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                codec_b.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver_b as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    let nb =
        unsafe { ffi::cx_codec_encode(codec_b.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) };
    assert_eq!(
        nb, 1,
        "same-call SPS + PPS + IDR must assemble into 1 valid keyframe"
    );
    assert_eq!(results[0].key, 1);
    assert_eq!(results[0].length, sps.len() + pps.len() + idr_bytes.len());
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_b.0) }, 2);

    // Scenario C: Submitted-frame region association security check.
    // Call 0 protects r0 (EAGAIN); Call 1 protects r1, and driver returns pts=0 decoded from f1
    // (which is WHITE inside r0 and BLACK inside r1). Because pts=0 must be checked against
    // Frame 0's mask r0 (NOT Frame 1's mask r1!), output_safe() must drop with -2!
    let unsafe_for_r0 = encode_reference_h264_stream(w, h, &[(&f1, &[r1])]);
    let mut driver_c = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::from([
            MockV4l2Packet::Eagain,
            MockV4l2Packet::Data {
                bytes: unsafe_for_r0[0].0.clone(),
                pts: 0,
                key_flag: true,
            },
        ]),
    });
    let codec_c = open_codec(w as i32, h as i32, 800_000, 1, 0);
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                codec_c.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver_c as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    assert_eq!(
        unsafe { ffi::cx_codec_encode(codec_c.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) },
        0
    );
    let nc =
        unsafe { ffi::cx_codec_encode(codec_c.0, f1.as_ptr(), 0, &r1, 1, results.as_mut_ptr()) };
    assert_eq!(
        nc, -2,
        "pts=0 output violating Frame 0 mask r0 must be dropped even if Frame 1 mask r1 is black"
    );

    // Scenario D: Real hardware error (EIO) falls back cleanly to software and delivers a keyframe.
    let eio = unsafe { ffi::cx_codec_test_eio_code() };
    let mut driver_d = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::from([MockV4l2Packet::Error(eio)]),
    });
    let codec_d = open_codec(w as i32, h as i32, 800_000, 1, 0);
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                codec_d.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver_d as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    let nd =
        unsafe { ffi::cx_codec_encode(codec_d.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) };
    assert_eq!(
        nd, 1,
        "EIO must fall back cleanly to software and emit a frame"
    );
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_d.0) }, 0);
    assert_eq!(unsafe { ffi::cx_codec_backend(codec_d.0) }, 2);

    // Scenario E: Persistent EAGAIN stall across 8 distinct changed frames falls back to software.
    let mut driver_e = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::new(), // always returns EAGAIN
    });
    let codec_e = open_codec(w as i32, h as i32, 800_000, 1, 0);
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                codec_e.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver_e as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    let mut distinct_frame = f0.clone();
    let unmasked_px = (200 * w + 200) * 4;
    for i in 0..7u8 {
        distinct_frame[unmasked_px] = i.wrapping_mul(29).wrapping_add(1);
        let n = unsafe {
            ffi::cx_codec_encode(
                codec_e.0,
                distinct_frame.as_ptr(),
                0,
                &r0,
                1,
                results.as_mut_ptr(),
            )
        };
        assert_eq!(n, 0, "warmup frame {i} must stay on V4L2");
        assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_e.0) }, 2);
    }
    distinct_frame[unmasked_px] = 250;
    let n_stall = unsafe {
        ffi::cx_codec_encode(
            codec_e.0,
            distinct_frame.as_ptr(),
            0,
            &r0,
            1,
            results.as_mut_ptr(),
        )
    };
    assert_eq!(
        n_stall, 1,
        "8th stalled EAGAIN frame must fall back to software and emit a frame"
    );
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_e.0) }, 0);
    assert_eq!(unsafe { ffi::cx_codec_backend(codec_e.0) }, 2);
    assert_eq!(unsafe { ffi::cx_codec_pending_hardware(codec_e.0) }, 0);

    // Scenario F: Bounded idle-drain timeout falls back cleanly to software if hardware never delivers.
    let mut driver_f = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::new(), // always returns EAGAIN
    });
    let codec_f = open_codec(w as i32, h as i32, 800_000, 1, 0);
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                codec_f.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver_f as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    assert_eq!(
        unsafe { ffi::cx_codec_encode(codec_f.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) },
        0
    );
    assert_eq!(driver_f.sent.len(), 1);
    for tick in 0..11 {
        let n = unsafe {
            ffi::cx_codec_encode(codec_f.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr())
        };
        assert_eq!(n, 0, "bounded idle drain tick {tick} must keep waiting");
        assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_f.0) }, 2);
        assert_eq!(unsafe { ffi::cx_codec_pending_hardware(codec_f.0) }, 1);
        assert_eq!(driver_f.sent.len(), 1, "idle drain must not re-send input");
    }
    let n_timeout =
        unsafe { ffi::cx_codec_encode(codec_f.0, f0.as_ptr(), 0, &r0, 1, results.as_mut_ptr()) };
    assert_eq!(
        n_timeout, 1,
        "12th idle drain EAGAIN must fall back to software and deliver the frame"
    );
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(codec_f.0) }, 0);
    assert_eq!(unsafe { ffi::cx_codec_backend(codec_f.0) }, 2);
    assert_eq!(unsafe { ffi::cx_codec_pending_hardware(codec_f.0) }, 0);
}

#[test]
fn mp08_v4l2m2m_sessions_arms_idle_refine_on_eagain_and_clears_after_final_drain() {
    use super::sessions::{Encode, Sessions};
    use std::sync::atomic::Ordering;

    let (w, h) = (320usize, 240usize);
    let r0 = Rect {
        left: 16,
        top: 16,
        right: 64,
        bottom: 64,
    };
    let f0 = make_solid_frame_with_black_box(w, h, [220, 220, 220, 255], r0);
    let encoded = encode_reference_h264_stream(w, h, &[(&f0, &[r0])]);

    let mut driver = Box::new(MockV4l2Driver {
        sent: Vec::new(),
        responses: std::collections::VecDeque::from([
            MockV4l2Packet::Eagain,
            MockV4l2Packet::Data {
                bytes: encoded[0].0.clone(),
                pts: 0,
                key_flag: true,
            },
        ]),
    });

    let tmp_root = std::env::temp_dir().join(format!(
        "cx-v4l2-refine-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&tmp_root).unwrap();
    struct CleanDir(std::path::PathBuf);
    impl Drop for CleanDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _guard = CleanDir(tmp_root.clone());

    let mut sessions = Sessions::new(w as i32, h as i32, tmp_root.clone());
    let req = |id: u64, serial: u64| -> Encode {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "encoder": "v4l2-idle-test",
            "serial": serial,
            "bitrate": 800_000,
            "reset": false,
            "regions": [{"x": 16, "y": 16, "width": 48, "height": 48}],
            "stripes": false,
            "reduced": false,
            "unprotected": false,
        }))
        .unwrap()
    };

    // Seed session once so we can attach our deterministic V4L2 test ops on the real Codec,
    // then run EAGAIN -> finish_encode (must arm sessions.refine!) -> idle drain -> finish_encode
    // (must publish the completed packet and clear sessions.refine!).
    let q1 = req(1, 1);
    let mut job1 = sessions.begin_encode(&q1).unwrap();
    assert_eq!(
        unsafe {
            ffi::cx_codec_test_attach_v4l2(
                job1.codec.0,
                mock_v4l2_send,
                mock_v4l2_recv,
                (&mut *driver as *mut MockV4l2Driver).cast(),
                1,
            )
        },
        0
    );
    job1.resets = 0;
    let out1 = Sessions::run_encode(&job1, f0.as_ptr()).unwrap();
    let reply1 = sessions.finish_encode(&q1, job1, out1).unwrap();
    assert_eq!(reply1["backend"], "native-v4l2m2m");
    assert_eq!(reply1["stripes"].as_array().unwrap().len(), 0);
    assert!(
        sessions.refine.load(Ordering::Relaxed),
        "empty EAGAIN reply with pending V4L2 frame must arm worker idle refine"
    );

    // Idle drain tick (identical frame f0, no changed capture): dequeues pts=0 and clears refine!
    let q2 = req(2, 2);
    let job2 = sessions.begin_encode(&q2).unwrap();
    let out2 = Sessions::run_encode(&job2, f0.as_ptr()).unwrap();
    let reply2 = sessions.finish_encode(&q2, job2, out2).unwrap();
    assert_eq!(reply2["backend"], "native-v4l2m2m");
    assert_eq!(reply2["stripes"].as_array().unwrap().len(), 1);
    assert_eq!(reply2["stripes"][0]["key"], true);
    assert_eq!(reply2["stripes"][0]["sequence"], 1);
    assert!(reply2["packet"]["name"].as_str().is_some());
    assert!(
        !sessions.refine.load(Ordering::Relaxed),
        "worker idle refine must clear once the final pending V4L2 frame is drained"
    );
    assert_eq!(
        driver.sent,
        vec![(0, true)],
        "idle drain must not submit duplicate frames"
    );
}

#[test]
fn mp08_hardware_path_falls_back_cleanly_to_software_with_masked_decode_check() {
    // The codec reads its encoder switch from the environment: each case runs in a child process of its own.
    const CASE: &str = "CHARIOX_TEST_CODEC_FALLBACK_CASE";
    let Some(case) = std::env::var_os(CASE) else {
        for (case, software) in [("default", None), ("software", Some("1"))] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "--nocapture"])
                .arg("display_native::tests::mp08_hardware_path_falls_back_cleanly_to_software_with_masked_decode_check")
                .env(CASE, case)
                .env_remove("CHARIOX_BROWSER_DISPLAY_SOFTWARE");
            if let Some(value) = software {
                child.env("CHARIOX_BROWSER_DISPLAY_SOFTWARE", value);
            }
            let output = child.output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{case}: {text}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };

    let (w, h) = (320usize, 240usize);
    let regions = [Rect {
        left: 32,
        top: 24,
        right: 96,
        bottom: 88,
    }];

    // 1. Default mode (hardware requested): on a host without VAAPI or V4L2 M2M hardware,
    //    opening must fall back cleanly to software, preserve diagnostics, encode masked
    //    keyframes and deltas, and pass the independent H.264 decode check.
    if case == "software" {
        return software_only_codec_checks(w, h, &regions);
    }
    let hw_requested = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 800_000, 1, 0) });
    assert!(!hw_requested.0.is_null());
    let backend = unsafe { ffi::cx_codec_backend(hw_requested.0) };
    let hw_backend = unsafe { ffi::cx_codec_hardware_backend(hw_requested.0) };
    if hw_backend == 0 {
        assert_eq!(
            backend, 2,
            "without a hardware encoder, default open must report software fallback (2)"
        );
        let diagnostic =
            unsafe { std::ffi::CStr::from_ptr(ffi::cx_codec_diagnostic(hw_requested.0)) }
                .to_string_lossy();
        assert!(
            !diagnostic.is_empty(),
            "software fallback must retain hardware probe diagnostics"
        );
    } else {
        // A chip that is there may hold its first pictures back, so what follows holds for the software only. The V4L2 tests
        // above cover the chip's own way.
        assert_eq!(backend, 1);
        return;
    }
    let mut prev_guards = unsafe { ffi::cx_codec_guard_decodes(hw_requested.0) };
    for cycle in 0..3u8 {
        let source = vec![if cycle % 2 == 0 { 210 } else { 140 }; w * h * 4];
        let before = source.clone();
        let mut rows = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                hw_requested.0,
                source.as_ptr(),
                if cycle == 0 { 255 } else { 0 },
                regions.as_ptr(),
                regions.len(),
                rows.as_mut_ptr(),
            )
        };
        assert_eq!(
            source, before,
            "fallback masking must not mutate source frame"
        );
        assert_eq!(count, 1, "fallback must emit one whole-frame H.264 packet");
        assert!(rows[0].length > 0 && rows[0].length < 1024 * 1024);
        assert_eq!(rows[0].key != 0, cycle == 0);
        assert_eq!(rows[0].sequence, (cycle as u64) + 1);
        let guards = unsafe { ffi::cx_codec_guard_decodes(hw_requested.0) };
        assert!(
            guards > prev_guards,
            "masked frame on software fallback must run the independent decode check"
        );
        prev_guards = guards;
        assert_eq!(unsafe { ffi::cx_codec_pending_hardware(hw_requested.0) }, 0);
    }
}

/// CHARIOX_BROWSER_DISPLAY_SOFTWARE=1 disables hardware probing and encodes through the same masked
/// independent-decode path.
fn software_only_codec_checks(w: usize, h: usize, regions: &[Rect]) {
    let sw_only = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 800_000, 1, 0) });
    assert!(!sw_only.0.is_null());
    assert_eq!(unsafe { ffi::cx_codec_backend(sw_only.0) }, 0);
    assert_eq!(unsafe { ffi::cx_codec_hardware_backend(sw_only.0) }, 0);
    let source = vec![180u8; w * h * 4];
    let mut rows = [RowResult::default(); 8];
    let count = unsafe {
        ffi::cx_codec_encode(
            sw_only.0,
            source.as_ptr(),
            255,
            regions.as_ptr(),
            regions.len(),
            rows.as_mut_ptr(),
        )
    };
    assert_eq!(count, 1);
    assert!(rows[0].length > 0 && rows[0].key != 0);
    assert!(unsafe { ffi::cx_codec_guard_decodes(sw_only.0) } >= 1);
}

#[test]
fn mp08_unprotected_low_bitrate_idr_avoids_vbv_grey_blanking_and_reuses_encoder() {
    let (w, h) = (1920, 1080);
    // High-contrast document + 12 px alternating black/white marker stripe (WP33 shape).
    let mut source = vec![255u8; w * h * 4];
    // Sparse enough for a key picture below 45 KB: a larger one is encoded again at 1280x720.
    for y in (40..900).step_by(60) {
        for x in (80..1820).step_by(14) {
            for dy in 0..10 {
                for dx in 0..7 {
                    let o = ((y + dy) * w + x + dx) * 4;
                    source[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
    }
    for j in 0..24 {
        let v = if j % 2 == 0 { 255u8 } else { 0u8 };
        for dy in 0..24 {
            for dx in 0..12 {
                let o = ((560 + dy) * w + 600 + j * 12 + dx) * 4;
                source[o..o + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
    }
    // At 1 Mbit/s, x264 without qpmax=51 enters emergency QP 52..69 and zeroes
    // coefficients to solid grey (Y=128 -> repair bounds cover the entire marker).
    let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 1_000_000, 1, 0) });
    assert!(!codec.0.is_null());
    for reset in [255u32, 0, 255] {
        let mut rows = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                source.as_ptr(),
                reset,
                std::ptr::null(),
                0,
                rows.as_mut_ptr(),
            )
        };
        assert_eq!(count, 1);
        assert_eq!(rows[0].key != 0, reset != 0);
        assert_eq!(
            unsafe { ffi::cx_codec_reduced(codec.0) },
            0,
            "the page must fit at full size"
        );
        if reset != 0 {
            assert_eq!(rows[0].sequence, 1);
            assert!(rows[0].length <= 45000, "IDR length {}", rows[0].length);
        }
    }
    if unsafe { ffi::cx_codec_openh264(codec.0) } == 0 {
        let white_y = unsafe { ffi::cx_codec_recon_luma(codec.0, 40, 40) };
        let mark_w = unsafe { ffi::cx_codec_recon_luma(codec.0, 606, 570) };
        let mark_b = unsafe { ffi::cx_codec_recon_luma(codec.0, 618, 570) };
        assert!(
            white_y >= 200,
            "unprotected IDR top slice must stay bright white, got Y={white_y} (QP>51 blanking gives 128)"
        );
        assert!(
            (mark_w - mark_b).abs() >= 140,
            "unprotected IDR marker stripe must keep contrast, got [{mark_w}, {mark_b}]"
        );
    }
}

#[test]
fn mp08_x264_capped_crf_avoids_abr_overshoot_on_sparse_page_motion_and_reconfigs_rate() {
    let (w, h) = (1920, 1080);
    let codec = Codec(unsafe { ffi::cx_codec_open(w as i32, h as i32, 8_000_000, 1, 0) });
    assert!(!codec.0.is_null());
    if unsafe { ffi::cx_codec_openh264(codec.0) } != 0 {
        return;
    }
    let mut frame = vec![255u8; w * h * 4];
    let mut p_sizes = Vec::new();
    for tick in 0..12usize {
        // Static white page with a moving 900x420 box (WP33 shape) + moving colored bars.
        for y in 169..589 {
            for x in 28..928 {
                let o = (y * w + x) * 4;
                frame[o..o + 4].copy_from_slice(&[251, 233, 220, 255]);
            }
        }
        for row in 0..10 {
            let bx = 28 + (tick * 8 + row * 71) % 750;
            let by = 169 + row * 38;
            let color: [u8; 4] = match row % 3 {
                0 => [188, 77, 22, 255],
                1 => [47, 99, 24, 255],
                _ => [87, 34, 179, 255],
            };
            for dy in 0..26 {
                for dx in 0..120 {
                    let o = ((by + dy) * w + bx + dx) * 4;
                    frame[o..o + 4].copy_from_slice(&color);
                }
            }
        }
        let mut rows = [RowResult::default(); 8];
        let count = unsafe {
            ffi::cx_codec_encode(
                codec.0,
                frame.as_ptr(),
                if tick == 0 { 255 } else { 0 },
                std::ptr::null(),
                0,
                rows.as_mut_ptr(),
            )
        };
        assert_eq!(count, 1);
        if tick >= 2 {
            p_sizes.push(rows[0].length);
        }
        if tick == 6 {
            assert_eq!(unsafe { ffi::cx_codec_rate(codec.0, 2_000_000) }, 0);
        }
    }
    let avg = p_sizes.iter().sum::<usize>() / p_sizes.len();
    assert!(
        avg < 3500,
        "capped CRF 25 must avoid 8 Mbit/s ABR low-QP overshoot on sparse box motion (got avg={avg}B, sizes={p_sizes:?})"
    );
}

#[test]
fn row_2375_null_codec_handle_fails_cleanly_instead_of_segfaulting() {
    let source = vec![0u8; 64 * 64 * 4];
    let mut results = [RowResult::default(); 8];
    let mut bounds = [0i32; 4];
    let mut cpu = [1.0f64; 6];
    unsafe {
        assert_eq!(
            ffi::cx_codec_encode(
                std::ptr::null_mut(),
                source.as_ptr(),
                255,
                std::ptr::null(),
                0,
                results.as_mut_ptr(),
            ),
            -1
        );
        assert_eq!(ffi::cx_codec_rate(std::ptr::null_mut(), 1_000_000), -1);
        ffi::cx_codec_repair_bounds(
            std::ptr::null_mut(),
            source.as_ptr(),
            std::ptr::null(),
            255,
            4,
            8,
            16,
            24,
            bounds.as_mut_ptr(),
        );
        assert_eq!(bounds, [4, 8, 20, 32]);
        assert_eq!(ffi::cx_codec_backend(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_hardware_backend(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_openh264(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_reduced(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_refining(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_pending_hardware(std::ptr::null_mut()), 0);
        assert_eq!(ffi::cx_codec_guard_decodes(std::ptr::null_mut()), 0);
        assert_eq!(
            std::ffi::CStr::from_ptr(ffi::cx_codec_diagnostic(std::ptr::null_mut()))
                .to_str()
                .unwrap(),
            ""
        );
        ffi::cx_codec_cpu(std::ptr::null_mut(), cpu.as_mut_ptr());
        assert_eq!(cpu, [0.0; 6]);
        ffi::cx_codec_unprotected(std::ptr::null_mut(), 1);
    }
}

#[test]
fn row_2375_missing_codec_dir_fails_with_message_not_segfault() {
    use std::os::unix::process::ExitStatusExt as _;
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TempDirGuard(std::env::temp_dir().join(format!(
        "chariox-row2375-empty-codecs-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    )));
    std::fs::create_dir_all(&dir.0).expect("create empty codec dir");
    let exe = std::env::current_exe().expect("current test binary");
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "display_native::tests::mp08_contention_fallback_motion_encodes_the_client_admitted_reduced_geometry",
            "--nocapture",
        ])
        .env("CHARIOX_BROWSER_DISPLAY_CODEC_DIR", &dir.0)
        .output()
        .expect("run child test process");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.signal().is_none(),
        "missing bundled codec library must not crash with signal {:?}:\n{combined}",
        output.status.signal()
    );
    assert!(
        !output.status.success(),
        "child test with empty codec dir must fail cleanly:\n{combined}"
    );
    assert!(
        combined.contains("native codec unavailable"),
        "child failure must explain missing native codec:\n{combined}"
    );
}
