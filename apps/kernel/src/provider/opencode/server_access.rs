//! The password the kernel gave each OpenCode server it talks to.
//!
//! The password never enters the server's address, which logs and views show.
//! Keyed by address, so a reused port replaces its entry.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::DaemonError;
use crate::provider::ProviderCredentialEnvironment;

/// OpenCode reads its server password here.
pub(crate) const PASSWORD_ENV: &str = "OPENCODE_PASSWORD";

/// A password a terminal client made for the server it is about to have started, so that the
/// client can reach that server. It is sent only to the kernel and never shown.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NativeServerPassword(String);

impl NativeServerPassword {
    /// As long as a password of the kernel's own, and safe in an environment and a header.
    fn usable(&self) -> bool {
        (43..=128).contains(&self.0.len())
            && self
                .0
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }
}

impl std::fmt::Debug for NativeServerPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("NativeServerPassword(..)")
    }
}

static SERVERS: OnceLock<Mutex<BTreeMap<String, Zeroizing<String>>>> = OnceLock::new();

fn with_servers<T>(use_servers: impl FnOnce(&mut BTreeMap<String, Zeroizing<String>>) -> T) -> T {
    let mut servers = SERVERS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use_servers(&mut servers)
}

/// The password a new server gets: the terminal client's, if it sent one, else a fresh one.
pub(super) fn server_password(
    chosen: Option<&NativeServerPassword>,
) -> Result<String, DaemonError> {
    match chosen {
        None => Ok(new_password()),
        Some(chosen) if chosen.usable() => Ok(chosen.0.clone()),
        Some(_) => Err(DaemonError::LocalTransport {
            operation: super::OPENCODE_CATALOG_START,
            message: "the terminal client sent a password OpenCode's server cannot use".into(),
        }),
    }
}

pub(super) fn new_password() -> String {
    let mut bytes = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Every later request to `base_url` carries this password.
pub(crate) fn remember_password(base_url: &str, password: &str) {
    with_servers(|servers| {
        servers.insert(base_url.to_string(), Zeroizing::new(password.to_string()));
    });
}

/// The password of the server at `base_url`, for the next kernel that takes the server over.
pub(crate) fn credentials(base_url: &str) -> ProviderCredentialEnvironment {
    let mut credentials = ProviderCredentialEnvironment::default();
    with_servers(|servers| {
        if let Some(password) = servers.get(base_url) {
            credentials.insert(PASSWORD_ENV, password.clone());
        }
    });
    credentials
}

/// The `Authorization` header line for a request to `base_url`, or nothing.
pub(crate) fn authorization_header(base_url: &str) -> String {
    with_servers(|servers| {
        servers
            .get(base_url)
            .map(|password| {
                // The user name is fixed: OpenCode knows no other.
                let credentials = base64::engine::general_purpose::STANDARD
                    .encode(format!("opencode:{}", password.as_str()));
                format!("Authorization: Basic {credentials}\r\n")
            })
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_clients_password_is_used_when_it_is_strong_and_never_printed() {
        let made = "abcDEF0123456789_-abcDEF0123456789_-abcDEF01";
        let chosen = NativeServerPassword(made.into());
        assert_eq!(server_password(Some(&chosen)).unwrap(), made);
        assert!(!format!("{chosen:?}").contains("abc"));
        assert_ne!(server_password(None).unwrap(), made);
        for weak in [
            "",
            "short",
            "abcDEF0123456789_-abcDEF0123456789 -abcDEF01\n",
        ] {
            let error = server_password(Some(&NativeServerPassword(weak.into()))).unwrap_err();
            assert!(weak.is_empty() || !error.to_string().contains(weak));
        }
    }

    #[test]
    fn a_server_gets_its_own_password_and_a_reused_address_a_new_one() {
        let address = "http://127.0.0.1:1";
        assert_eq!(authorization_header(address), "");
        let (first, second) = (new_password(), new_password());
        assert_ne!(first, second);
        assert!(first.len() >= 40);
        remember_password(address, "made-up");
        assert_eq!(
            authorization_header(address),
            "Authorization: Basic b3BlbmNvZGU6bWFkZS11cA==\r\n"
        );
        remember_password(address, &second);
        assert!(!authorization_header(address).contains("b3BlbmNvZGU6bWFkZS11cA=="));
        assert_eq!(authorization_header("http://127.0.0.1:2"), "");
    }
}
