// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Two short soft tones played at call volume when the other side ends the call (row 1803).

use std::f64::consts::TAU;

const RATE_HZ: usize = 16_000;
const PITCH_HZ: f64 = 425.0;
/// A tenth of full scale: well under a voice at the same call volume.
const PEAK: f64 = 0.1;
const TONE: usize = RATE_HZ * 120 / 1_000;
const PAUSE: usize = RATE_HZ * 100 / 1_000;
/// Each tone comes and goes in 15 ms, so it does not click.
const FADE: usize = RATE_HZ * 15 / 1_000;

/// Both tones as 16 kHz mono s16le, 0.34 seconds.
pub(super) fn pcm() -> Vec<u8> {
    let tone = (0..TONE).map(|at| {
        let fade = (at.min(TONE - 1 - at) as f64 / FADE as f64).min(1.0);
        let wave = (TAU * PITCH_HZ * at as f64 / RATE_HZ as f64).sin();
        (wave * fade * PEAK * f64::from(i16::MAX)) as i16
    });
    tone.clone()
        .chain(std::iter::repeat_n(0, PAUSE))
        .chain(tone)
        .flat_map(i16::to_le_bytes)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_1803_two_soft_tones_with_a_pause_and_no_click() {
        let raw = pcm();
        assert_eq!(raw.len(), (2 * TONE + PAUSE) * 2);
        let (pairs, remainder) = raw.as_chunks::<2>();
        assert!(remainder.is_empty());
        let samples: Vec<i16> = pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
        let (first, rest) = samples.split_at(TONE);
        let (pause, second) = rest.split_at(PAUSE);
        assert_eq!(first, second);
        assert!(pause.iter().all(|sample| *sample == 0));
        let loudest = first.iter().map(|sample| sample.unsigned_abs()).max();
        assert!((3_000..=3_277).contains(&loudest.unwrap()), "{loudest:?}");
        assert_eq!((first[0], first[TONE - 1]), (0, 0));
        // No step is larger than the tone itself makes.
        let step = (TAU * PITCH_HZ / RATE_HZ as f64 * PEAK * f64::from(i16::MAX)) as i32 + 20;
        for pair in samples.windows(2) {
            assert!((i32::from(pair[1]) - i32::from(pair[0])).abs() <= step);
        }
    }
}
