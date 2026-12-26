// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A phone's own display program: it lights the panel for a call, lifts the black cover of a locked phone, and draws the
//! call itself while the page hangs. The kernel tells it when the page has drawn the ringing screen and who is calling; it
//! tells the kernel which button of its own picture the person pressed. Names and numbers go only over this socket, never
//! into a file or a log.

#[cfg(unix)]
use serde::Deserialize;
use serde::Serialize;

/// The datagram socket the display program listens on, in the session's runtime directory. Each message is one `KioskWord`.
pub(crate) const KIOSK_SCREEN_SOCKET: &str = "chariox-kiosk-screen.sock";
/// The datagram socket the kernel listens on there. Each message is one `KioskPress`.
pub(crate) const KIOSK_PRESS_SOCKET: &str = "chariox-kiosk-press.sock";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KioskWord {
    /// The page has drawn the ringing screen of this modem call.
    Drawn(String),
    /// Every call that rings or is answered now, the oldest first.
    Calls(Vec<KioskCall>),
    /// Accepted "Hey phone": light the locked panel the same way a double press does.
    WakeTalk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct KioskCall {
    /// The kernel's own id, which a press names.
    pub id: String,
    pub modem_call: String,
    pub name: Option<String>,
    pub number: Option<String>,
    /// What the ringing card says while it waits for the person; None once somebody chose or the call is answered.
    pub card: Option<String>,
    /// Unix time in milliseconds; None while it rings.
    pub answered_at_ms: Option<u64>,
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KioskPress {
    Answer(String),
    Decline(String),
    HangUp(String),
    /// Power key pressed once while an unlocked talk panel is showing: stop talk without locking.
    StopTalk,
    /// No press: the display program has just started and knows no call yet.
    Started,
}

/// Never waits. A machine without a display program has no socket.
#[cfg(unix)]
pub(crate) fn tell(word: &KioskWord) {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return;
    };
    let path = std::path::Path::new(&runtime_dir).join(KIOSK_SCREEN_SOCKET);
    let told = serde_json::to_vec(word)
        .map_err(std::io::Error::other)
        .and_then(|message| {
            let socket = std::os::unix::net::UnixDatagram::unbound()?;
            socket.set_nonblocking(true)?;
            socket.send_to(&message, &path)
        });
    match told {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            crate::logging::warn_with_fields(
                "calls.card",
                "the display program was not told about a call",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        _ => {}
    }
}

#[cfg(not(unix))]
pub(crate) fn tell(_word: &KioskWord) {}

/// The presses on the display program's own picture.
#[cfg(unix)]
pub(crate) struct KioskPresses(tokio::net::UnixDatagram);

#[cfg(unix)]
impl KioskPresses {
    /// None on a machine without a session's runtime directory: it has no display program either.
    pub(crate) fn listen() -> std::io::Result<Option<Self>> {
        let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
            return Ok(None);
        };
        let path = std::path::Path::new(&runtime_dir).join(KIOSK_PRESS_SOCKET);
        // A kernel that ended without a goodbye leaves its socket behind.
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        tokio::net::UnixDatagram::bind(&path).map(|socket| Some(Self(socket)))
    }

    pub(crate) async fn next(&self) -> std::io::Result<KioskPress> {
        let mut message = [0; 512];
        let length = self.0.recv(&mut message).await?;
        serde_json::from_slice(&message[..length]).map_err(std::io::Error::other)
    }
}
