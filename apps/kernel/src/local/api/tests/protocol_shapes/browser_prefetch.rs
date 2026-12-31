// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3011 (local 1135): background tab prewarming marks `MirrorSubscribe` and `DisplaySubscribe`
//! with `prefetch: true` so the host never loads or mirrors a postponed tab while visible subscribes
//! resume it without stealing Chrome's foreground.
use super::*;
use crate::local::{KernelBrowserCommand, KernelBrowserRequest};
use sha2::{Digest, Sha256};

#[test]
fn row3011_browser_prefetch_1135_snapshot_hash() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1135);
    };
    let bytes = include_bytes!("browser-prefetch-1135.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "c126696f5329d1d60f366ef3489f2ef4cc4ad4f49311ce047041a89a7062deba"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(snapshot["local_protocol"], 1135);
    for request in snapshot["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), request);
    }
    let mirror = KernelBrowserCommand::MirrorSubscribe {
        tab_id: "t".into(),
        generation: 1,
        device_scale_factor: 1,
        wire: Some(2),
        navigation_preview: None,
        font_requirements: None,
        font_absent: None,
        viewport_first: None,
        visited_links: None,
        layout_delta: None,
        child_splice: None,
        layout_width: None,
        layout_height: None,
        inline_initial_packet: None,
        known_sheets: vec![],
        known_fonts: vec![],
        prefetch: None,
    };
    assert!(
        serde_json::to_value(LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
            command: mirror
        }))
        .unwrap()["KernelBrowser"]["command"]
            .get("prefetch")
            .is_none()
    );
    let display = KernelBrowserCommand::DisplaySubscribe {
        tab_id: "t".into(),
        generation: 1,
        target: None,
        codecs: vec!["png".into()],
        bitrate: 4_000_000,
        device_scale_factor: 1,
        initial_push: false,
        tab_display: false,
        viewer_density_stills: false,
        resize_rebind: false,
        focused: None,
        prefetch: false,
    };
    assert!(
        serde_json::to_value(LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
            command: display
        }))
        .unwrap()["KernelBrowser"]["command"]
            .get("prefetch")
            .is_none()
    );
}
