// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: allocated 720 (P1) Tab display: one page display per Tab, parked while the mirror paints.
use super::*;
use crate::local::{KernelBrowserCommand, KernelBrowserRequest};
use sha2::{Digest, Sha256};

#[test]
fn mp08_mp10_mp11_tab_display_720_snapshot_hash() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 720);
    };
    let bytes = include_bytes!("browser-tab-display-720.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "24822e28ab2927396570afa973e605f2d333e015b0d219b095f80c6e50cb5c19"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(snapshot["local_protocol"], 720);
    for request in snapshot["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), request);
    }
    let subscribe = KernelBrowserCommand::DisplaySubscribe {
        tab_id: "t".into(),
        generation: 1,
        target: None,
        codecs: vec!["png".into(), "avc1.420033".into()],
        bitrate: 8_000_000,
        device_scale_factor: 1,
        initial_push: false,
        tab_display: false,
        viewer_density_stills: false,
        resize_rebind: false,
        focused: None,
        prefetch: false,
    };
    // An older viewer's subscribe is unchanged on the wire.
    assert!(
        serde_json::to_value(LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
            command: subscribe
        }))
        .unwrap()["KernelBrowser"]["command"]
            .get("tab_display")
            .is_none()
    );
    assert!(
        serde_json::from_value::<KernelBrowserCommand>(serde_json::json!({
            "op":"display_park","subscription_id":"s","generation":7,"parked":true,"observed_by":"forged"
        }))
        .is_err(),
        "caller identity must come from transport admission"
    );
}

#[test]
fn row487_display_resize_rebind_1015_shape_is_pinned() {
    // Row 487 (local 1015, relay peer unchanged): a default visible-page subscription may ask `resize_rebind` of a kernel
    // that advertises `display_resize_rebind_v1`; the kernel keeps it across a Browser window resize and its frames name the
    // new window epoch (`binding_sequence`).
    let bytes = include_bytes!("browser-display-resize-rebind-1015.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "358de1414f7059ccf95a7abbe4d5c28adef1546be6c15e011f9901a5a2d1e587"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["peer_protocol"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    let subscribe: LocalDaemonRequest =
        serde_json::from_value(fixture["subscribe"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(subscribe).unwrap(),
        fixture["subscribe"]
    );
    let wire = serde_json::json!({"KernelBrowser": {"result": fixture["subscribed"]}});
    let typed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    assert_eq!(fixture["rebound_frame"]["binding_sequence"], 3);
    assert!(crate::local::RUNTIME_CONTROL_CAPABILITIES.contains(&"display_resize_rebind_v1"));
}

#[test]
fn row1363_display_film_names_a_place_and_never_a_screen() {
    let spot = serde_json::json!({"place": [0.0, 130.2, 432.0, 242.4], "view": [432.0, 912.0]});
    for film in [
        serde_json::json!({"op":"display_film","subscription_id":"s","generation":7,"spot":spot}),
        serde_json::json!({"op":"display_film","subscription_id":"s","generation":7}),
    ] {
        let parsed: KernelBrowserCommand = serde_json::from_value(film.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), film);
    }
    for (field, forged) in [
        ("screen", serde_json::json!("/run/user/1000/wayland-0")),
        ("observed_by", serde_json::json!("forged")),
        (
            "spot",
            serde_json::json!({"place": [0, 0, 1], "view": [1, 1]}),
        ),
        (
            "spot",
            serde_json::json!({"place": [0, 0, 1, 1], "view": [1, 1], "screen": "/x"}),
        ),
    ] {
        let mut film =
            serde_json::json!({"op":"display_film","subscription_id":"s","generation":7});
        film[field] = forged;
        assert!(
            serde_json::from_value::<KernelBrowserCommand>(film).is_err(),
            "{field}"
        );
    }
    assert!(crate::local::RUNTIME_CONTROL_CAPABILITIES.contains(&"display_film_v1"));
}
