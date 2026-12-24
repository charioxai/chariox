// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use base64::Engine;
use chariox_app_package::TrustedPublisher;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

/// Optional self-hosted or custom Chariox Store configuration (`[store]` in `config.toml`).
/// Without a URL here, the Store of the linked Cloud is used, then the public Store
/// of a release with its Chariox publisher pins.
/// An explicit URL can also use an owner-configured custom publisher.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserStoreConfig {
    pub url: Option<String>,
    pub publisher_id: Option<String>,
    pub key_id: Option<String>,
    pub public_key_base64: Option<String>,
}

pub(crate) fn is_allowed_store_url(raw: &str) -> Result<url::Url, DaemonError> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| DaemonError::InvalidConfig {
        field: "store.url",
        message: "the Store URL must be a valid https:// URL (or http:// on loopback)",
    })?;
    if !parsed.has_host() {
        return Err(DaemonError::InvalidConfig {
            field: "store.url",
            message: "the Store URL must include a host",
        });
    }
    let loopback = matches!(
        parsed.host_str(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    );
    if parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback) {
        Ok(parsed)
    } else {
        Err(DaemonError::InvalidConfig {
            field: "store.url",
            message: "the Store URL must use https:// (http:// is allowed only for loopback)",
        })
    }
}

/// Validates a Store URL advertised by a linked Cloud: plain https:// (or loopback http://)
/// without query string, fragment, or embedded credentials.
pub(crate) fn parse_cloud_store_url(raw: &str) -> Result<String, DaemonError> {
    let parsed = is_allowed_store_url(raw)?;
    if parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(DaemonError::InvalidConfig {
            field: "store.url",
            message: "a Cloud Store URL must not include query, fragment, or credentials",
        });
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn parse_store_public_key(public_key_base64: &str) -> Result<VerifyingKey, DaemonError> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(public_key_base64.trim().as_bytes())
        .map_err(|_| DaemonError::InvalidConfig {
            field: "store.public_key_base64",
            message: "store public_key_base64 must be valid base64",
        })?;
    let bytes: [u8; 32] = raw.try_into().map_err(|_| DaemonError::InvalidConfig {
        field: "store.public_key_base64",
        message: "store public_key_base64 must decode to 32 Ed25519 bytes",
    })?;
    let public_key = VerifyingKey::from_bytes(&bytes).map_err(|_| DaemonError::InvalidConfig {
        field: "store.public_key_base64",
        message: "store public_key_base64 is not a valid Ed25519 key",
    })?;
    if public_key.is_weak() {
        return Err(DaemonError::InvalidConfig {
            field: "store.public_key_base64",
            message: "store public_key_base64 is a weak Ed25519 key",
        });
    }
    Ok(public_key)
}

pub(crate) fn parse_store_publisher_pin(
    publisher_id: &str,
    key_id: &str,
    public_key_base64: &str,
) -> Result<TrustedPublisher, DaemonError> {
    let publisher_id = publisher_id.trim();
    let key_id = key_id.trim();
    if publisher_id.is_empty() || key_id.is_empty() {
        return Err(DaemonError::InvalidConfig {
            field: "store.publisher_id",
            message: "store publisher_id and key_id must not be empty",
        });
    }
    let public_key = parse_store_public_key(public_key_base64)?;
    Ok(TrustedPublisher {
        publisher_id: publisher_id.to_owned(),
        key_id: key_id.to_owned(),
        public_key,
    })
}

impl UserStoreConfig {
    pub(super) fn validate(&self) -> Result<(), DaemonError> {
        if let Some(url) = self.url.as_deref() {
            let _ = is_allowed_store_url(url)?;
        }
        // Live config mutations update one key at a time, so validate each
        // configured pin field independently and allow staged partial states.
        // Incomplete pins are ignored by `configured_publisher_pin()` and never trusted.
        if let Some(publisher_id) = self.publisher_id.as_deref() {
            if publisher_id.trim().is_empty() {
                return Err(DaemonError::InvalidConfig {
                    field: "store.publisher_id",
                    message: "store publisher_id must not be empty",
                });
            }
        }
        if let Some(key_id) = self.key_id.as_deref() {
            if key_id.trim().is_empty() {
                return Err(DaemonError::InvalidConfig {
                    field: "store.key_id",
                    message: "store key_id must not be empty",
                });
            }
        }
        if let Some(public_key_base64) = self.public_key_base64.as_deref() {
            let _ = parse_store_public_key(public_key_base64)?;
        }
        Ok(())
    }

    /// Share the release origin with Setup and the kernel client. It does not depend on
    /// account preferences or sign-in state.
    pub(crate) fn public_url() -> Result<String, DaemonError> {
        let origin =
            include_str!("../../../../packages/kernel-client/src/default-control-plane.ts")
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix("export const DEFAULT_CONTROL_PLANE_URL = \"")?
                        .strip_suffix('"')
                })
                .ok_or(DaemonError::InvalidConfig {
                    field: "store.url",
                    message: "the release is missing the public Store origin",
                })?;
        let url = is_allowed_store_url(origin)?;
        Ok(format!("{}/store", url.as_str().trim_end_matches('/')))
    }

    pub(crate) fn configured_url(&self) -> Result<Option<String>, DaemonError> {
        let Some(raw) = std::env::var("CHARIOX_STORE_URL")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                self.url
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
        else {
            return Ok(None);
        };
        let parsed = is_allowed_store_url(&raw)?;
        Ok(Some(parsed.as_str().trim_end_matches('/').to_owned()))
    }

    pub(crate) fn configured_publisher_pin(&self) -> Option<TrustedPublisher> {
        let publisher_id = std::env::var("CHARIOX_STORE_PUBLISHER_ID")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.publisher_id.clone());
        let key_id = std::env::var("CHARIOX_STORE_KEY_ID")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.key_id.clone());
        let public_key_base64 = std::env::var("CHARIOX_STORE_PUBLIC_KEY_BASE64")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.public_key_base64.clone());
        match (publisher_id, key_id, public_key_base64) {
            (Some(pid), Some(kid), Some(pk)) => parse_store_publisher_pin(&pid, &kid, &pk).ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CharioxUserConfig, DaemonConfig};
    use ed25519_dalek::SigningKey;

    #[test]
    fn custom_store_pin_supports_staged_live_add_and_remove_without_trusting_partial_pin() {
        let mut config = DaemonConfig::for_tests();
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());

        // Start empty: no custom pin is trusted.
        assert!(config
            .user_config
            .store
            .configured_publisher_pin()
            .is_none());

        // Stage 1: setting store.publisher_id alone succeeds and does not activate trust.
        config
            .set_user_config_value("store.publisher_id", "com.custom.store")
            .expect("first pin field must persist cleanly");
        assert!(config
            .user_config
            .store
            .configured_publisher_pin()
            .is_none());

        // Stage 2: setting store.key_id succeeds and still does not activate trust.
        config
            .set_user_config_value("store.key_id", "selfhosted-2026")
            .expect("second pin field must persist cleanly");
        assert!(config
            .user_config
            .store
            .configured_publisher_pin()
            .is_none());

        // Invalid public_key_base64 is rejected atomically without mutating in-memory config.
        let before_invalid = config.user_config.store.clone();
        assert!(config
            .set_user_config_value("store.public_key_base64", "not-valid-base64!")
            .is_err());
        assert_eq!(config.user_config.store, before_invalid);

        // Stage 3: setting a valid public_key_base64 completes and activates the custom pin.
        config
            .set_user_config_value("store.public_key_base64", &pub_b64)
            .expect("third pin field must persist cleanly");
        let pin = config
            .user_config
            .store
            .configured_publisher_pin()
            .expect("complete pin must activate trust");
        assert_eq!(pin.publisher_id, "com.custom.store");
        assert_eq!(pin.key_id, "selfhosted-2026");
        assert_eq!(pin.public_key, signing.verifying_key());

        // Persisted TOML reloads cleanly.
        let raw_toml = std::fs::read_to_string(&config.user_config_path).unwrap();
        let reloaded: CharioxUserConfig = toml::from_str(&raw_toml).unwrap();
        assert_eq!(reloaded.store, config.user_config.store);

        // Removal 1: clearing the first pin field succeeds and immediately deactivates trust.
        config
            .unset_user_config_value("store.publisher_id")
            .expect("first pin field removal must succeed");
        assert!(config
            .user_config
            .store
            .configured_publisher_pin()
            .is_none());

        // Partial pin persisted on disk still validates on reload without activating trust.
        let partial_toml = std::fs::read_to_string(&config.user_config_path).unwrap();
        let partial_reloaded: CharioxUserConfig = toml::from_str(&partial_toml).unwrap();
        partial_reloaded.store.validate().unwrap();
        assert!(partial_reloaded.store.configured_publisher_pin().is_none());

        // Removal 2 & 3: clear remaining fields cleanly.
        config
            .unset_user_config_value("store.key_id")
            .expect("second pin field removal must succeed");
        config
            .unset_user_config_value("store.public_key_base64")
            .expect("third pin field removal must succeed");
        assert_eq!(config.user_config.store, UserStoreConfig::default());
        assert!(config
            .user_config
            .store
            .configured_publisher_pin()
            .is_none());
    }

    #[test]
    fn parse_cloud_store_url_accepts_plain_https_or_loopback_and_rejects_unsafe_forms() {
        assert_eq!(
            parse_cloud_store_url("https://store.example.test/").unwrap(),
            "https://store.example.test"
        );
        assert_eq!(
            parse_cloud_store_url("https://cloud.example.test/store/").unwrap(),
            "https://cloud.example.test/store"
        );
        assert_eq!(
            parse_cloud_store_url("http://127.0.0.1:8790/store/").unwrap(),
            "http://127.0.0.1:8790/store"
        );
        for bad in [
            "http://store.example.test",
            "https://store.example.test?a=1",
            "https://store.example.test#frag",
            "https://u:p@store.example.test",
            "not a url",
        ] {
            assert!(parse_cloud_store_url(bad).is_err(), "{bad}");
        }
    }
}
