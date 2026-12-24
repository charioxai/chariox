// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A phone's own display program: it lights the panel for a call and lifts the black cover of a locked phone. It asks
//! the modem itself; the kernel only tells it when the page has drawn the ringing screen, so that it uncovers it at
//! once. The display program then tells the phone's ring program that the call is visible.

/// The datagram socket the display program listens on, in the session's runtime directory. Each message is one modem
/// call id.
pub(crate) const KIOSK_SCREEN_SOCKET: &str = "chariox-kiosk-screen.sock";

/// The page has drawn the ringing screen of this modem call. Never waits. A machine without a display program has no
/// socket.
#[cfg(unix)]
pub(crate) fn tell_ring_screen_drawn(modem_call_id: &str) {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return;
    };
    let path = std::path::Path::new(&runtime_dir).join(KIOSK_SCREEN_SOCKET);
    let told = std::os::unix::net::UnixDatagram::unbound().and_then(|socket| {
        socket.set_nonblocking(true)?;
        socket.send_to(modem_call_id.as_bytes(), &path)
    });
    match told {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            crate::logging::warn_with_fields(
                "calls.card",
                "the display program was not told that the ringing screen is drawn",
                serde_json::json!({ "modem_call_id": modem_call_id, "error": error.to_string() }),
            );
        }
        _ => {}
    }
}

#[cfg(not(unix))]
pub(crate) fn tell_ring_screen_drawn(_modem_call_id: &str) {}
