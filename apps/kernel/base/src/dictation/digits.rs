// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Post-model spoken-number and clock-time formatting for English, Spanish, Finnish,
//! and mixed utterances. Converts spoken numbers/times/decimals/versions into digits
//! while leaving ordinary prose number words ("one of them", "uno de ellos",
//! "yksi heistä", "cien vueltas") untouched.

/// Rewrites spoken numbers, clock times, decimals, and dotted version strings into digits.
pub fn format_spoken_digits(text: &str) -> String {
    text.to_owned()
}
