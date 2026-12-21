// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Device pack manifests: `/usr/lib/chariox/devices/<pack>.json`.
//!
//! ```json
//! {
//!   "pack": "example-phone",
//!   "version": "1.0.0",
//!   "protocol": 1,
//!   "services": {
//!     "audio": "/run/chariox/devices/example-phone/audio.sock",
//!     "telephony": "builtin:modemmanager"
//!   },
//!   "data": { "camera": { "flash_leds": ["white:flash"] } }
//! }
//! ```
//!
//! A service value is either the absolute path of the Unix socket the pack's program listens on, or
//! `builtin:<name>`: the pack asks for one of the kernel's own implementations (for example the generic
//! ModemManager one) and so declares that the device has the part. `data` carries device values the kernel's
//! generic implementations use (panel geometry, flash LED names, sensor quirks); it is per service.

use crate::services::{Service, RESERVED_SERVICES};
use crate::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The directory a device's packs install their manifests into.
pub const MANIFEST_DIR: &str = "/usr/lib/chariox/devices";

/// The prefix of a service value that names a kernel implementation instead of a socket.
pub const BUILTIN_PREFIX: &str = "builtin:";

/// The longest socket path a Unix socket address holds (`sun_path` is 108 bytes with its NUL).
pub const MAX_SOCKET_PATH_BYTES: usize = 107;

/// Where a declared service is served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceSource {
    /// The pack's program on this Unix socket.
    Socket(PathBuf),
    /// A kernel implementation, by name.
    Builtin(String),
}

/// One parsed and checked manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub pack: String,
    pub version: String,
    pub protocol: u32,
    pub services: BTreeMap<Service, ServiceSource>,
    pub data: BTreeMap<Service, Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    pack: String,
    version: String,
    #[serde(default = "default_protocol")]
    protocol: u32,
    #[serde(default)]
    services: BTreeMap<String, String>,
    #[serde(default)]
    data: BTreeMap<String, Value>,
}

fn default_protocol() -> u32 {
    PROTOCOL_VERSION
}

/// Why a manifest was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Not JSON, or not the manifest's shape.
    Malformed(String),
    /// Written for a protocol version this kernel does not speak.
    Protocol(u32),
    /// A field breaks a rule (pack name, socket path, unknown or reserved service).
    Invalid(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(detail) => write!(f, "malformed device manifest: {detail}"),
            Self::Protocol(version) => write!(
                f,
                "device manifest is for device service v{version}; this kernel speaks v{PROTOCOL_VERSION}"
            ),
            Self::Invalid(detail) => write!(f, "invalid device manifest: {detail}"),
        }
    }
}

impl std::error::Error for ManifestError {}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !name.starts_with('-')
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let raw: RawManifest = serde_json::from_slice(bytes)
            .map_err(|error| ManifestError::Malformed(error.to_string()))?;
        if raw.protocol != PROTOCOL_VERSION {
            return Err(ManifestError::Protocol(raw.protocol));
        }
        if !valid_name(&raw.pack) {
            return Err(ManifestError::Invalid(format!(
                "pack name `{}` must be 1-64 lowercase letters, digits or dashes",
                raw.pack
            )));
        }
        if raw.version.is_empty()
            || raw.version.len() > 64
            || !raw.version.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(ManifestError::Invalid(
                "version must be 1-64 printable characters".into(),
            ));
        }
        let service_of = |name: &str| {
            if RESERVED_SERVICES.contains(&name) {
                return Err(ManifestError::Invalid(format!(
                    "service `{name}` is reserved for a later version"
                )));
            }
            Service::parse(name)
                .ok_or_else(|| ManifestError::Invalid(format!("unknown service `{name}`")))
        };
        let mut services = BTreeMap::new();
        for (name, value) in &raw.services {
            let service = service_of(name)?;
            services.insert(service, parse_source(name, value)?);
        }
        let mut data = BTreeMap::new();
        for (name, value) in raw.data {
            let service = service_of(&name)?;
            if !value.is_object() {
                return Err(ManifestError::Invalid(format!(
                    "data for `{name}` must be an object"
                )));
            }
            data.insert(service, value);
        }
        Ok(Self {
            pack: raw.pack,
            version: raw.version,
            protocol: raw.protocol,
            services,
            data,
        })
    }

    /// The manifest as JSON, the shape [`Manifest::parse`] reads.
    pub fn to_json(&self) -> Value {
        let services: BTreeMap<&str, String> = self
            .services
            .iter()
            .map(|(service, source)| {
                let value = match source {
                    ServiceSource::Socket(path) => path.display().to_string(),
                    ServiceSource::Builtin(name) => format!("{BUILTIN_PREFIX}{name}"),
                };
                (service.as_str(), value)
            })
            .collect();
        let data: BTreeMap<&str, &Value> = self
            .data
            .iter()
            .map(|(service, value)| (service.as_str(), value))
            .collect();
        serde_json::json!({
            "pack": self.pack,
            "version": self.version,
            "protocol": self.protocol,
            "services": services,
            "data": data,
        })
    }
}

fn parse_source(service: &str, value: &str) -> Result<ServiceSource, ManifestError> {
    if let Some(name) = value.strip_prefix(BUILTIN_PREFIX) {
        if !valid_name(name) {
            return Err(ManifestError::Invalid(format!(
                "`{service}`: builtin name `{name}` must be lowercase letters, digits or dashes"
            )));
        }
        return Ok(ServiceSource::Builtin(name.to_string()));
    }
    if !value.starts_with('/')
        || value.len() < 2
        || value.ends_with('/')
        || value.contains('\0')
        || value.split('/').any(|part| part == "..")
    {
        return Err(ManifestError::Invalid(format!(
            "`{service}`: a socket must be an absolute path without `..`"
        )));
    }
    if value.len() > MAX_SOCKET_PATH_BYTES {
        return Err(ManifestError::Invalid(format!(
            "`{service}`: socket path is longer than {MAX_SOCKET_PATH_BYTES} bytes"
        )));
    }
    Ok(ServiceSource::Socket(PathBuf::from(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sockets_builtins_and_data() {
        let manifest = Manifest::parse(
            br#"{"pack":"example-phone","version":"1.2.0","services":{
                "audio":"/run/chariox/devices/example-phone/audio.sock",
                "telephony":"builtin:modemmanager"},
                "data":{"display":{"panel":{"width_px":1080,"height_px":2280}}}}"#,
        )
        .unwrap();
        assert_eq!(manifest.pack, "example-phone");
        assert_eq!(manifest.protocol, 1);
        assert_eq!(
            manifest.services[&Service::Audio],
            ServiceSource::Socket("/run/chariox/devices/example-phone/audio.sock".into())
        );
        assert_eq!(
            manifest.services[&Service::Telephony],
            ServiceSource::Builtin("modemmanager".into())
        );
        assert_eq!(manifest.data[&Service::Display]["panel"]["width_px"], 1080);
        assert_eq!(
            Manifest::parse(manifest.to_json().to_string().as_bytes()).unwrap(),
            manifest
        );
    }

    #[test]
    fn refuses_what_v1_does_not_define() {
        let cases: [(&[u8], &str); 10] = [
            (
                br#"{"pack":"x","version":"1","services":{"platform":"/run/x"}}"#,
                "reserved",
            ),
            (
                br#"{"pack":"x","version":"1","services":{"radio":"/run/x"}}"#,
                "unknown service",
            ),
            (
                br#"{"pack":"x","version":"1","services":{"audio":"run/x"}}"#,
                "absolute",
            ),
            (
                br#"{"pack":"x","version":"1","services":{"audio":"/run/../x"}}"#,
                "absolute",
            ),
            (
                br#"{"pack":"x","version":"1","services":{"audio":"/"}}"#,
                "absolute",
            ),
            (
                br#"{"pack":"x","version":"1","services":{"audio":"/run/chariox/"}}"#,
                "absolute",
            ),
            (br#"{"pack":"X","version":"1"}"#, "pack name"),
            (br#"{"pack":"x","version":"1","protocol":2}"#, "v2"),
            (
                br#"{"pack":"x","version":"1","extra":true}"#,
                "unknown field",
            ),
            (
                br#"{"pack":"x","version":"1","data":{"camera":[1]}}"#,
                "object",
            ),
        ];
        for (bytes, expected) in cases {
            let error = Manifest::parse(bytes).unwrap_err().to_string();
            assert!(error.contains(expected), "{expected}: {error}");
        }
        let long = format!(
            r#"{{"pack":"x","version":"1","services":{{"audio":"/{}"}}}}"#,
            "a".repeat(MAX_SOCKET_PATH_BYTES)
        );
        assert!(Manifest::parse(long.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("longer"));
    }
}
