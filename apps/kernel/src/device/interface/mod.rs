// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Device service v1 on the kernel side: which device pack serves which part of this machine.
//!
//! At start the kernel reads the manifests in `/usr/lib/chariox/devices/*.json` (`CHARIOX_DEVICE_MANIFEST_DIR`
//! for drills). A service a pack declares is served by that pack: over its Unix socket with the clients here, or by
//! the kernel implementation it names (`builtin:<name>`). Every other service uses the kernel's generic Linux
//! implementation, configured with the pack's `data` when a pack supplies device values. No manifest means a
//! generic Linux machine. The wire format is the `chariox-device-interface` package (`MIT OR Apache-2.0`).

#[cfg(unix)]
mod audio;
#[cfg(unix)]
mod client;
mod parts;
#[cfg(unix)]
mod telephony;
#[cfg(all(test, unix))]
mod tests;

pub use chariox_device_interface as wire;
pub use chariox_device_interface::{Manifest, Service, ServiceSource};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub use parts::{since_boot_ms, ScreenUse};
pub use parts::{
    Display, GenericDisplay, GenericPower, GenericSensors, KioskScreenFile, Lock, Power, Sensors,
    KIOSK_SCREEN_STATE_FILE,
};

#[cfg(unix)]
pub use audio::SocketCallAudioBridge;
#[cfg(unix)]
pub use client::{EventStream, PackClient};
#[cfg(unix)]
pub use parts::{SocketDisplay, SocketLock, SocketPower, SocketSensors};
#[cfg(unix)]
pub use telephony::{SocketModemBackend, SocketSmsBackend};

use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Environment variable naming another manifest directory (drills, a machine image under test).
pub const MANIFEST_DIR_ENV: &str = "CHARIOX_DEVICE_MANIFEST_DIR";

/// Kernel implementations a manifest may name with `builtin:<name>`.
pub mod builtin {
    /// Voice calls and SMS through ModemManager (the generic Linux implementation).
    pub const MODEMMANAGER: &str = "modemmanager";
    /// Call audio of a Qualcomm q6 DSP phone: the DSP pseudo-port routes and the in-call switches, configured by the
    /// pack's `audio` data. Kept in the kernel until the pack serves it over its own socket.
    pub const QCOM_Q6_DSP: &str = "qcom-q6-dsp";
    /// Call audio through the phone shell's call audio daemon (callaudiod) and card profiles.
    pub const CALLAUDIOD: &str = "callaudiod";
    /// Screen state from the kiosk session's state file.
    pub const KIOSK_SCREEN: &str = "kiosk-screen";
}

/// One manifest the kernel uses, with the file it came from.
#[derive(Debug, Clone)]
pub struct LoadedManifest {
    pub path: PathBuf,
    pub manifest: Manifest,
}

/// Who serves one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    /// A pack declares it.
    Pack { pack: String, source: ServiceSource },
    /// Nobody declares it: the kernel's generic implementation.
    Generic,
}

/// How the kernel knows whether this machine has phone calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelephonyDetection {
    /// A pack declares telephony.
    Declared(ServiceSource),
    /// Packs are installed and none declares telephony: no calls on this machine.
    NotDeclared,
    /// No manifest at all: a generic Linux machine; ModemManager decides as before.
    Unmanaged,
}

/// The device packs of this machine and the service each serves.
#[derive(Debug, Clone, Default)]
pub struct DeviceRegistry {
    manifests: Vec<LoadedManifest>,
    refused: Vec<(PathBuf, String)>,
    providers: BTreeMap<Service, (usize, ServiceSource)>,
    conflicts: Vec<(Service, String, String)>,
}

impl DeviceRegistry {
    /// A machine without packs: every service is generic.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The packs of this machine, read once per kernel process. Production wiring only: a test builds its own
    /// registry, so no test reads the test machine's manifests.
    pub fn of_this_machine() -> Arc<Self> {
        static MACHINE: std::sync::OnceLock<Arc<DeviceRegistry>> = std::sync::OnceLock::new();
        MACHINE.get_or_init(Self::read_this_machine).clone()
    }

    fn read_this_machine() -> Arc<Self> {
        let dir = std::env::var_os(MANIFEST_DIR_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(wire::manifest::MANIFEST_DIR));
        let registry = Self::load(&dir);
        registry.log_summary(&dir);
        Arc::new(registry)
    }

    /// Reads `dir/*.json` in file-name order. A manifest that does not parse is left out and remembered; when two
    /// packs declare one service, the first file wins.
    pub fn load(dir: &Path) -> Self {
        let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .collect(),
            Err(_) => Vec::new(),
        };
        files.sort();
        let mut registry = Self::default();
        for path in files {
            let parsed = std::fs::read(&path)
                .map_err(|error| error.to_string())
                .and_then(|bytes| Manifest::parse(&bytes).map_err(|error| error.to_string()));
            match parsed {
                Ok(manifest) => registry.add(path, manifest),
                Err(error) => registry.refused.push((path, error)),
            }
        }
        registry
    }

    /// Adds one manifest (tests and [`DeviceRegistry::load`]).
    pub fn add(&mut self, path: PathBuf, manifest: Manifest) {
        let index = self.manifests.len();
        for (service, source) in &manifest.services {
            match self.providers.get(service) {
                Some((winner, _)) => self.conflicts.push((
                    *service,
                    self.manifests[*winner].manifest.pack.clone(),
                    manifest.pack.clone(),
                )),
                None => {
                    self.providers.insert(*service, (index, source.clone()));
                }
            }
        }
        self.manifests.push(LoadedManifest { path, manifest });
    }

    pub fn with_manifest(mut self, manifest: Manifest) -> Self {
        let path = PathBuf::from(format!("{}.json", manifest.pack));
        self.add(path, manifest);
        self
    }

    pub fn has_manifests(&self) -> bool {
        !self.manifests.is_empty()
    }

    pub fn manifests(&self) -> &[LoadedManifest] {
        &self.manifests
    }

    /// Manifest files that were left out, with why.
    pub fn refused(&self) -> &[(PathBuf, String)] {
        &self.refused
    }

    pub fn provider(&self, service: Service) -> Provider {
        match self.providers.get(&service) {
            Some((index, source)) => Provider::Pack {
                pack: self.manifests[*index].manifest.pack.clone(),
                source: source.clone(),
            },
            None => Provider::Generic,
        }
    }

    /// The socket of the pack program serving `service`, if a pack serves it over a socket.
    pub fn socket(&self, service: Service) -> Option<&Path> {
        match self.providers.get(&service) {
            Some((_, ServiceSource::Socket(path))) => Some(path),
            _ => None,
        }
    }

    /// The kernel implementation a pack asked for, if it named one.
    pub fn builtin(&self, service: Service) -> Option<&str> {
        match self.providers.get(&service) {
            Some((_, ServiceSource::Builtin(name))) => Some(name),
            _ => None,
        }
    }

    /// Device values for `service`: from the pack serving it, else from the first pack that supplies some.
    pub fn data(&self, service: Service) -> Option<&Value> {
        if let Some((index, _)) = self.providers.get(&service) {
            if let Some(data) = self.manifests[*index].manifest.data.get(&service) {
                return Some(data);
            }
        }
        self.manifests
            .iter()
            .find_map(|loaded| loaded.manifest.data.get(&service))
    }

    /// One key of [`DeviceRegistry::data`], read as `T`. A value of the wrong shape is logged and ignored, so a bad
    /// pack value leaves the generic default.
    pub fn data_value<T: DeserializeOwned>(&self, service: Service, key: &str) -> Option<T> {
        let value = self.data(service)?.get(key)?;
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "device.packs",
                    "a device pack value has the wrong shape; the generic default is used",
                    serde_json::json!({ "service": service.as_str(), "key": key, "error": error.to_string() }),
                );
                None
            }
        }
    }

    /// The file the pack writes the outcome of its repair of lost calls to.
    pub fn telephony_health_file(&self) -> Option<PathBuf> {
        let file: PathBuf = self.data_value(Service::Telephony, "health_file")?;
        let direct = file.is_absolute()
            && !file
                .components()
                .any(|part| part == std::path::Component::ParentDir);
        if !direct {
            crate::logging::warn_with_fields(
                "device.packs",
                "the pack's telephony health file must be an absolute path without `..`; it is not used",
                serde_json::json!({ "file": file }),
            );
        }
        direct.then_some(file)
    }

    pub fn telephony(&self) -> TelephonyDetection {
        match self.providers.get(&Service::Telephony) {
            Some((_, source)) => TelephonyDetection::Declared(source.clone()),
            None if self.has_manifests() => TelephonyDetection::NotDeclared,
            None => TelephonyDetection::Unmanaged,
        }
    }

    /// What the kernel uses, for its log and for drills.
    pub fn summary(&self) -> Value {
        let services: BTreeMap<&str, Value> = Service::ALL
            .iter()
            .map(|service| {
                let value = match self.provider(*service) {
                    Provider::Pack { pack, source } => serde_json::json!({
                        "pack": pack,
                        "source": match source {
                            ServiceSource::Socket(path) => path.display().to_string(),
                            ServiceSource::Builtin(name) => format!("builtin:{name}"),
                        },
                    }),
                    Provider::Generic => Value::String("generic".into()),
                };
                (service.as_str(), value)
            })
            .collect();
        serde_json::json!({
            "packs": self.manifests.iter().map(|loaded| serde_json::json!({
                "pack": loaded.manifest.pack,
                "version": loaded.manifest.version,
                "file": loaded.path.display().to_string(),
            })).collect::<Vec<_>>(),
            "refused": self.refused.iter().map(|(path, error)| serde_json::json!({
                "file": path.display().to_string(),
                "error": error,
            })).collect::<Vec<_>>(),
            "conflicts": self.conflicts.iter().map(|(service, kept, ignored)| serde_json::json!({
                "service": service.as_str(), "kept": kept, "ignored": ignored,
            })).collect::<Vec<_>>(),
            "services": services,
        })
    }

    fn log_summary(&self, dir: &Path) {
        if !self.has_manifests() && self.refused.is_empty() {
            return;
        }
        let mut fields = self.summary();
        fields["dir"] = Value::String(dir.display().to_string());
        if self.refused.is_empty() && self.conflicts.is_empty() {
            crate::logging::info_with_fields("device.packs", "device packs loaded", fields);
        } else {
            crate::logging::warn_with_fields(
                "device.packs",
                "some device pack manifests were not used",
                fields,
            );
        }
    }

    /// The screen state source: the pack's `lock` program, else the kiosk session's state file in `runtime_dir`.
    pub fn lock(&self, runtime_dir: Option<PathBuf>) -> Arc<dyn Lock> {
        #[cfg(unix)]
        if let Some(socket) = self.socket(Service::Lock) {
            return Arc::new(SocketLock::new(PackClient::new(Service::Lock, socket)));
        }
        Arc::new(KioskScreenFile::new(runtime_dir))
    }

    /// The panel description: the pack's `display` program, else the pack's `display.panel` data, else none.
    pub fn display(&self, backlight_dir: PathBuf) -> Arc<dyn Display> {
        #[cfg(unix)]
        if let Some(socket) = self.socket(Service::Display) {
            return Arc::new(SocketDisplay::new(PackClient::new(
                Service::Display,
                socket,
            )));
        }
        Arc::new(GenericDisplay::new(
            self.data_value(Service::Display, "panel"),
            backlight_dir,
        ))
    }

    pub fn sensors(&self) -> Arc<dyn Sensors> {
        #[cfg(unix)]
        if let Some(socket) = self.socket(Service::Sensors) {
            return Arc::new(SocketSensors::new(PackClient::new(
                Service::Sensors,
                socket,
            )));
        }
        Arc::new(GenericSensors)
    }

    pub fn power(&self, power_supply_dir: PathBuf) -> Arc<dyn Power> {
        #[cfg(unix)]
        if let Some(socket) = self.socket(Service::Power) {
            return Arc::new(SocketPower::new(PackClient::new(Service::Power, socket)));
        }
        Arc::new(GenericPower::new(power_supply_dir))
    }
}

/// The error a kernel answers for a device part this machine does not have.
pub(crate) fn unsupported(
    service: Service,
    message: impl Into<String>,
) -> crate::error::DaemonError {
    crate::error::DaemonError::RelayTransport {
        operation: "device",
        code: format!("device_{}_unsupported", service.as_str()),
        message: message.into(),
        retryable: false,
    }
}
