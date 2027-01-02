// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::error::DaemonError;
use serde::{Deserialize, Serialize};

/// Capability advertised to Cloud so it only includes `event_service` in
/// `ControlPlaneResponse::Capabilities` for kernels that understand it.
pub const EVENT_SERVICE_CAPABILITY: &str = "event_service_v1";

/// HTTP request header carrying kernel capability tokens on Cloud control-plane calls.
/// Older Clouds ignore unknown headers while newer Clouds read it immediately on link.
pub const KERNEL_CAPABILITIES_HEADER: &str = "x-chariox-kernel-capabilities";

/// Public event service addresses supplied by a linked Cloud.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudEventServicePair {
    pub delivery_url: String,
    pub registry_url: String,
}

/// Validates a single Cloud-supplied event service URL: strict `https://` with a host
/// and no embedded credentials, query string, or fragment. Error messages never include
/// the rejected URL.
pub fn parse_cloud_event_service_url(raw: &str) -> Result<String, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.starts_with("https:///") {
        return Err(DaemonError::InvalidConfig {
            field: "event_service",
            message: "event service URL must include a host",
        });
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| DaemonError::InvalidConfig {
        field: "event_service",
        message: "event service URL must be a valid https:// URL",
    })?;
    if parsed.scheme() != "https" {
        return Err(DaemonError::InvalidConfig {
            field: "event_service",
            message: "event service URL must use https://",
        });
    }
    if !parsed.has_host() {
        return Err(DaemonError::InvalidConfig {
            field: "event_service",
            message: "event service URL must include a host",
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DaemonError::InvalidConfig {
            field: "event_service",
            message: "event service URL must not include credentials",
        });
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(DaemonError::InvalidConfig {
            field: "event_service",
            message: "event service URL must not include query or fragment",
        });
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

/// Validates a Cloud-supplied event service pair atomically: both URLs must pass.
pub fn parse_cloud_event_service_pair(
    delivery_url: &str,
    registry_url: &str,
) -> Result<CloudEventServicePair, DaemonError> {
    Ok(CloudEventServicePair {
        delivery_url: parse_cloud_event_service_url(delivery_url)?,
        registry_url: parse_cloud_event_service_url(registry_url)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_3373_strict_cloud_event_service_url_validation_rejects_unsafe_forms_without_leaking_url()
    {
        assert_eq!(
            parse_cloud_event_service_url("https://events.example.test/ws/").unwrap(),
            "https://events.example.test/ws"
        );
        assert_eq!(
            parse_cloud_event_service_url(" https://registry.example.test/ ").unwrap(),
            "https://registry.example.test"
        );
        for bad in [
            "http://events.example.test/ws",
            "http://127.0.0.1:8787/ws",
            "ws://events.example.test/ws",
            "wss://events.example.test/ws",
            "https://user:secret-pass@events.example.test/ws",
            "https://user@events.example.test/ws",
            "https:///missing-host",
            "https://events.example.test/ws?token=leak",
            "https://events.example.test/ws#frag",
            "not-a-url",
            "",
        ] {
            let error = parse_cloud_event_service_url(bad)
                .expect_err(bad)
                .to_string();
            assert!(
                !error.contains("example.test")
                    && !error.contains("secret-pass")
                    && !error.contains("127.0.0.1")
                    && !error.contains("token=leak"),
                "error message must not leak URL `{bad}`: {error}"
            );
        }
    }
}
