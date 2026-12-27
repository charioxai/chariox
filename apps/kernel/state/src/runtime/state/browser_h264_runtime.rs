// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The owner's `browser.h264` setting. This kernel's own browsers follow it in their controller. A Room's browser runs in
//! its slice, whose kernel does not know the setting: the home takes H.264 out of what a viewer offers.
use super::*;

const H264_CODEC: &str = "avc1.420033";

impl KernelRuntimeState {
    fn browser_h264(&self) -> bool {
        let config = self.owned.config_projection.snapshot();
        config.user_config.browser.h264
    }

    pub fn admits_codec(&self, codec: &str) -> bool {
        codec != H264_CODEC || self.browser_h264()
    }

    /// Without H.264 the screen is VP8 or VP9; a viewer that can show neither is told what to do.
    pub fn admit_room_display_codecs(&self, codecs: &mut Vec<String>) -> Result<(), DaemonError> {
        if self.browser_h264() {
            return Ok(());
        }
        codecs.retain(|codec| codec != H264_CODEC);
        if codecs.iter().any(|codec| codec.starts_with("vp")) {
            return Ok(());
        }
        Err(DaemonError::LocalTransport {
            operation: "Room shared display",
            message: "this app can show the screen only in H.264, which is off on this machine; turn H.264 video back on in Settings > Apps > Browser".into(),
        })
    }

    /// The setting changed: video that runs in the other codec ends, and its viewers open it again.
    pub async fn apply_browser_h264(&self) -> Result<(), DaemonError> {
        let h264 = self.browser_h264();
        #[cfg(all(feature = "native-display", target_os = "linux"))]
        if h264 {
            crate::runtime::browser_controller_process::native_codec::maybe_warm_openh264_in_background();
        }
        self.owned.room_display_leases.end_home();
        let host = self.owned.kernel_browser_host.clone();
        tokio::task::spawn_blocking(move || host.update_h264(h264))
            .await
            .map_err(|error| super::kernel_browser_runtime::host_error(error.to_string()))?
            .map_err(super::kernel_browser_runtime::host_error)
    }
}
