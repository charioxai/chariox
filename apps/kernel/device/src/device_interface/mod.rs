// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

pub use chariox_kernel_base::device_interface::*;

#[cfg(unix)]
mod audio;
#[cfg(unix)]
mod telephony;
#[cfg(all(test, unix))]
mod tests;

#[cfg(unix)]
pub use audio::SocketCallAudioBridge;
#[cfg(unix)]
pub use telephony::SocketModemBackend;
