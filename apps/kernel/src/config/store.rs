use base64::Engine;
use chariox_app_package::TrustedPublisher;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

/// Optional self-hosted or custom Chariox Store configuration (`[store]` in `config.toml`).
/// When `url` is unset, the kernel falls back to `CHARIOX_STORE_URL` and fails closed with
/// `store_not_configured` if no Store URL is configured.
/// Trusts the Chariox publisher pins shipped beside the kernel (`builtin_apps::chariox_publisher_keys()`)
/// plus any explicitly configured custom publisher pin.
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
        let any_pin = self.publisher_id.is_some()
            || self.key_id.is_some()
            || self.public_key_base64.is_some();
        if any_pin {
            match (
                self.publisher_id.as_deref(),
                self.key_id.as_deref(),
                self.public_key_base64.as_deref(),
            ) {
                (Some(publisher_id), Some(key_id), Some(public_key_base64)) => {
                    let _ = parse_store_publisher_pin(publisher_id, key_id, public_key_base64)?;
                }
                _ => {
                    return Err(DaemonError::InvalidConfig {
                        field: "store.public_key_base64",
                        message: "store.publisher_id, store.key_id, and store.public_key_base64 must be set together",
                    });
                }
            }
        }
        Ok(())
    }

    pub(crate) fn effective_url(&self) -> Result<String, DaemonError> {
        let raw = std::env::var("CHARIOX_STORE_URL")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| self.url.clone())
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "store_not_configured",
                message:
                    "No Store URL configured. Set store.url in config.toml or CHARIOX_STORE_URL."
                        .into(),
            })?;
        let parsed = is_allowed_store_url(&raw)?;
        Ok(parsed.as_str().trim_end_matches('/').to_owned())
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
