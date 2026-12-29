// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2989: a site sign-in (username + password) stored as one structured encrypted Vault value.
//! The kernel is the only reader and writer of its format. Errors are fixed sentences, so nothing
//! typed by the person reaches an error message, log, or agent-visible result.

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::DaemonError;

pub const MAX_SITE_LOGIN_USERNAME_CHARS: usize = 512;
pub const MAX_SITE_LOGIN_PASSWORD_BYTES: usize = 16 * 1024;

/// A site username and password pair stored encrypted inside the Vault.
/// Never serialized outside the encrypted Vault value.
#[derive(Deserialize, Serialize, Zeroize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub struct SiteLogin {
    username: String,
    password: String,
}

impl std::fmt::Debug for SiteLogin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SiteLogin([REDACTED])")
    }
}

fn invalid(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "vault_site_login",
        message: message.into(),
    }
}

pub fn validate_site_login_username(raw: &str) -> Result<String, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            crate::session::runtime_card_copy("credential_secret", "missing_username_error")
                .unwrap_or("Enter your username."),
        ));
    }
    if trimmed.chars().count() > MAX_SITE_LOGIN_USERNAME_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(invalid(
            "Enter a valid username (at most 512 characters, no control characters).",
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_site_login_password(raw: &str) -> Result<String, DaemonError> {
    if raw.is_empty() {
        return Err(invalid(
            crate::session::runtime_card_copy("credential_secret", "missing_password_error")
                .unwrap_or("Enter your password."),
        ));
    }
    if raw.len() > MAX_SITE_LOGIN_PASSWORD_BYTES {
        return Err(invalid("Password must be at most 16 KiB."));
    }
    Ok(raw.to_owned())
}

impl SiteLogin {
    /// Builds a validated sign-in pair. No minimum length is imposed on existing passwords:
    /// only empty values are refused.
    pub fn new(username: &str, password: &str) -> Result<Self, DaemonError> {
        let username = validate_site_login_username(username)?;
        let password = validate_site_login_password(password)?;
        Ok(Self { username, password })
    }

    /// Parses the canonical encrypted Vault value for a site sign-in.
    pub fn parse(value: &str) -> Result<Self, DaemonError> {
        let parsed: Self = serde_json::from_str(value)
            .map_err(|_| invalid("This Vault entry does not hold a valid saved site sign-in."))?;
        Self::new(&parsed.username, &parsed.password)
    }

    /// The canonical stored form inside the encrypted Vault.
    pub fn canonical(&self) -> Zeroizing<String> {
        Zeroizing::new(serde_json::to_string(self).expect("a site login serializes"))
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    /// Replaces only the password while preserving the saved username.
    pub fn with_password(&self, password: &str) -> Result<Self, DaemonError> {
        Self::new(&self.username, password)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_login_allows_short_passwords_refuses_invalid_and_never_echoes() {
        let short = SiteLogin::new("  octocat  ", "x").unwrap();
        assert_eq!(short.username(), "octocat");
        assert_eq!(short.password(), "x");
        assert!(!format!("{short:?}").contains("octocat"));
        assert!(!format!("{short:?}").contains("x"));

        let roundtrip = SiteLogin::parse(&short.canonical()).unwrap();
        assert_eq!(roundtrip.username(), "octocat");
        assert_eq!(roundtrip.password(), "x");

        let rotated = roundtrip.with_password("new-pass-42").unwrap();
        assert_eq!(rotated.username(), "octocat");
        assert_eq!(rotated.password(), "new-pass-42");

        for (bad_user, bad_pass) in [
            ("", "secret-token"),
            ("   ", "secret-token"),
            ("bad\nuser", "secret-token"),
            ("octocat", ""),
        ] {
            let err = SiteLogin::new(bad_user, bad_pass).unwrap_err();
            let text = format!("{err} {err:?}");
            assert!(!text.contains("secret-token"), "{text}");
            assert!(!text.contains("bad\nuser"), "{text}");
        }

        let extra_field =
            serde_json::json!({"username":"octocat","password":"pw","extra":1}).to_string();
        assert!(SiteLogin::parse(&extra_field).is_err());
        assert!(SiteLogin::parse("raw-plain-password").is_err());
    }
}
