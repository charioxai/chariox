// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Actual BackendBroker dispatch over the worker SDK wire, with the durable
//! writer and verified native-worker fixture. Host helpers record their inputs.
use super::*;
use serde_json::json;

fn host_helpers() -> crate::test_support::TestTempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::test_support::TestTempDir::new("app-host-helpers");
    let (clip, open) = if cfg!(target_os = "macos") {
        ("pbcopy", "open")
    } else {
        ("wl-copy", "xdg-open")
    };
    for (name, body) in [
        (clip, r#"/bin/cat > "$PATH/copied""#),
        (open, r#"printf '%s' "$1" > "$PATH/opened""#),
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::env::set_var("WAYLAND_DISPLAY", "test");
    std::env::set_var("PATH", dir.path());
    dir
}

#[test]
fn app_host_sdk_dispatch_acts_on_a_press_and_rejects_non_http_links() {
    crate::test_support::isolated_env_test!();
    let fixture = Fixture::with_clipboard(Mode::Ready, true);
    let helpers = host_helpers();
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(fixture.broker());
        peer.send("unsolicited", "host.open_link", json!({"url":"https://example.org"})).await;
        assert_eq!(peer.response().await.1.unwrap_err().code, "APPROVAL_REQUIRED");
        assert!(!helpers.path().join("opened").exists());
        peer.begin_invocation(json!({"kind":"human","id":"alice"})).await;
        for (method, params) in [
            (
                "host.open_link",
                serde_json::json!({"url":"file:///tmp/no"}),
            ),
            (
                "host.open_link",
                serde_json::json!({"url":"javascript:alert(1)"}),
            ),
            (
                "host.clipboard_write",
                serde_json::json!({"text":"x", "owner":"bob"}),
            ),
        ] {
            peer.send("bad", method, params).await;
            assert_eq!(
                peer.response().await.1.unwrap_err().code,
                "INVALID_ARGUMENT"
            );
        }
        peer.send("oversize", "host.clipboard_write", serde_json::json!({"text":"x".repeat(crate::runtime::app_host_broker::MAX_CLIPBOARD_BYTES + 1)})).await;
        assert_eq!(peer.response().await.1.unwrap_err().code, "LIMIT_EXCEEDED");
        peer.send(
            "copy",
            "host.clipboard_write",
            serde_json::json!({"text":"Hello\n世界"}),
        )
        .await;
        let copy = peer.response().await.1.unwrap();
        assert_eq!(copy["state"], "accepted");
        assert_eq!(copy["action"], json!({"kind":"clipboard_write","text":"Hello\n世界"}));
        assert_eq!(std::fs::read_to_string(helpers.path().join("copied")).unwrap(), "Hello\n世界");
        peer.send(
            "link",
            "host.open_link",
            serde_json::json!({"url":"https://example.org/a?x=%20"}),
        )
        .await;
        assert_eq!(peer.response().await.1.unwrap()["state"], "accepted");
        assert_eq!(std::fs::read_to_string(helpers.path().join("opened")).unwrap(), "https://example.org/a?x=%20");
        peer.close().await;
    });
}

#[test]
fn app_host_clipboard_requires_the_signed_write_capability_but_links_do_not() {
    crate::test_support::isolated_env_test!();
    let fixture = Fixture::new(Mode::Ready);
    let helpers = host_helpers();
    fixture.runtime.block_on(async {
        let mut peer = TestPeer::start_with(fixture.broker());
        peer.begin_invocation(json!({"kind":"agent","id":"assistant"}))
            .await;
        peer.send(
            "denied",
            "host.clipboard_write",
            serde_json::json!({"text":"no"}),
        )
        .await;
        assert_eq!(
            peer.response().await.1.unwrap_err().code,
            "CAPABILITY_REQUIRED"
        );
        peer.send(
            "link",
            "host.open_link",
            serde_json::json!({"url":"https://example.org"}),
        )
        .await;
        assert_eq!(peer.response().await.1.unwrap()["state"], "accepted");
        assert!(!helpers.path().join("copied").exists());
        peer.close().await;
    });
}
