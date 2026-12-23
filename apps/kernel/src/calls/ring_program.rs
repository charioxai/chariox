// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A phone's own ring program: the part of its session that plays the ring tone and vibrates. It asks the modem
//! itself, so a call rings without this kernel; the kernel only tells it when the ringing screen is drawn, so that
//! sound and screen come together. How long it waits for that is the ring program's own limit.

/// The datagram socket the ring program listens on, in the session's runtime directory. Each message is one modem
/// call id.
pub(crate) const RING_PROGRAM_SOCKET: &str = "chariox-ring.sock";

/// The ringing screen of this modem call is drawn. Never waits. A machine without a ring program has no socket.
#[cfg(unix)]
pub(crate) fn tell_screen_drawn(modem_call_id: &str) {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return;
    };
    let path = std::path::Path::new(&runtime_dir).join(RING_PROGRAM_SOCKET);
    let told = std::os::unix::net::UnixDatagram::unbound().and_then(|socket| {
        socket.set_nonblocking(true)?;
        socket.send_to(modem_call_id.as_bytes(), &path)
    });
    match told {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            crate::logging::warn_with_fields(
                "calls.card",
                "the ring program was not told that the ringing screen is drawn",
                serde_json::json!({ "modem_call_id": modem_call_id, "error": error.to_string() }),
            );
        }
        _ => {}
    }
}

#[cfg(not(unix))]
pub(crate) fn tell_screen_drawn(_modem_call_id: &str) {}
