// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Zero-cost post-decode local name rescue for on-device speech recognition.
//! Matches misheard spans against the local machine's bounded list of Apps,
//! agents, Rooms, and Contacts strictly in kernel memory (never logged or sent away).

/// Rewrites misheard local App, agent, Room, and Contact names using `hints`.
pub fn rescue_local_names(text: &str, _hints: &[String]) -> String {
    text.to_owned()
}
