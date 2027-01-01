// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Standalone lightweight Claude Code native hook helper (`chariox-claude-hook`).
//!
//! Links only `std`, `serde`, `serde_json`, `sha2`, and `libc` (~100x smaller than
//! `chariox-kernel`) so 8 hook invocations per turn finish in ~100 ms on ARM phones instead
//! of ~900 ms. Accepts either zero arguments or `--claude-native-hook` for hot-reload
//! compatibility with existing `settings.json` files.

fn main() {
    std::process::exit(chariox_claude_hook::run_claude_native_hook_from_process());
}
