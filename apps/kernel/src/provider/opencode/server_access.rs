//! What the kernel knows of each OpenCode server it talks to: the password it
//! gave the server, and whether the server speaks the version 2 interface.
//!
//! The password never enters the server's address, which logs and views show.
//! A run keeps it in its private launch environment, so a restarted kernel
//! finds it there again. Keyed by address, so a reused port replaces its entry.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use rand::RngCore as _;

/// OpenCode 2 reads its server password here; version 1 ignores it.
pub(crate) const PASSWORD_ENV: &str = "OPENCODE_PASSWORD";

#[derive(Default)]
struct Server {
    authorization: Option<String>,
    version_2: bool,
}

static SERVERS: OnceLock<Mutex<BTreeMap<String, Server>>> = OnceLock::new();

fn with_servers<T>(use_servers: impl FnOnce(&mut BTreeMap<String, Server>) -> T) -> T {
    let mut servers = SERVERS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use_servers(&mut servers)
}

pub(super) fn new_password() -> String {
    let mut bytes = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Every later request to `base_url` carries this password.
pub(crate) fn remember_password(base_url: &str, password: &str) {
    // The user name is fixed: OpenCode knows no other.
    let credentials =
        base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}"));
    with_servers(|servers| {
        servers.insert(
            base_url.to_string(),
            Server {
                authorization: Some(format!("Basic {credentials}")),
                version_2: false,
            },
        );
    });
}

/// The `Authorization` header line for a request to `base_url`, or nothing.
pub(crate) fn authorization_header(base_url: &str) -> String {
    with_servers(|servers| {
        servers
            .get(base_url)
            .and_then(|server| server.authorization.as_deref())
            .map(|value| format!("Authorization: {value}\r\n"))
            .unwrap_or_default()
    })
}

pub(crate) fn note_version_2(base_url: &str, version_2: bool) {
    with_servers(|servers| {
        if version_2 || servers.contains_key(base_url) {
            servers.entry(base_url.to_string()).or_default().version_2 = version_2;
        }
    });
}

pub(crate) fn is_version_2(base_url: &str) -> bool {
    with_servers(|servers| servers.get(base_url).is_some_and(|server| server.version_2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_gets_its_own_password_and_a_reused_address_a_new_one() {
        let address = "http://127.0.0.1:1";
        assert_eq!(authorization_header(address), "");
        let (first, second) = (new_password(), new_password());
        assert_ne!(first, second);
        assert!(first.len() >= 40);
        remember_password(address, "made-up");
        note_version_2(address, true);
        assert_eq!(
            authorization_header(address),
            "Authorization: Basic b3BlbmNvZGU6bWFkZS11cA==\r\n"
        );
        assert!(is_version_2(address));
        remember_password(address, &second);
        assert!(!is_version_2(address), "a new server is asked again");
        assert!(!is_version_2("http://127.0.0.1:2"));
    }
}
