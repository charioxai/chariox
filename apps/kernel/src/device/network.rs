//! Wi-Fi through NetworkManager, the service the phone shell's own Wi-Fi panel uses: the same radio
//! switch, the same networks in range and the same saved networks.
use crate::error::DaemonError;
use crate::local::{WifiCommand, WifiNetwork, WifiPassword, WifiSecurity, WifiState};
use std::collections::HashMap;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const DEVICE_TYPE_WIFI: u32 = 2;
// NM80211ApFlags / NM80211ApSecurityFlags.
const AP_PRIVACY: u32 = 0x1;
const KEY_MGMT_PSK: u32 = 0x100;
const KEY_MGMT_802_1X: u32 = 0x200;
const KEY_MGMT_SAE: u32 = 0x400;
const KEY_MGMT_OWE: u32 = 0x800;

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection(
        &self,
        connection: HashMap<&str, HashMap<&str, Value<'_>>>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    #[zbus(property)]
    fn wireless_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wireless_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Device {
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wireless",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Wireless {
    fn get_all_access_points(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn request_scan(&self, options: HashMap<&str, Value<'_>>) -> zbus::Result<()>;
    #[zbus(property)]
    fn active_access_point(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.AccessPoint",
    default_service = "org.freedesktop.NetworkManager"
)]
trait AccessPoint {
    #[zbus(property)]
    fn ssid(&self) -> zbus::Result<Vec<u8>>;
    #[zbus(property)]
    fn strength(&self) -> zbus::Result<u8>;
    #[zbus(property)]
    fn flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn wpa_flags(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn rsn_flags(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings"
)]
trait Settings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager"
)]
trait SavedConnection {
    fn get_settings(&self) -> zbus::Result<HashMap<String, HashMap<String, OwnedValue>>>;
    fn delete(&self) -> zbus::Result<()>;
}

/// How a network is joined; `Wep` is refused because it no longer protects anything.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyManagement {
    Open,
    Owe,
    Wep,
    Psk,
    Sae,
    Enterprise,
}

impl KeyManagement {
    fn of(flags: u32, wpa_flags: u32, rsn_flags: u32) -> Self {
        let security = wpa_flags | rsn_flags;
        if security & KEY_MGMT_802_1X != 0 {
            Self::Enterprise
        } else if security & KEY_MGMT_PSK != 0 {
            Self::Psk
        } else if security & KEY_MGMT_SAE != 0 {
            Self::Sae
        } else if security & KEY_MGMT_OWE != 0 {
            Self::Owe
        } else if flags & AP_PRIVACY != 0 {
            Self::Wep
        } else {
            Self::Open
        }
    }

    fn security(self) -> WifiSecurity {
        match self {
            Self::Open | Self::Owe => WifiSecurity::Open,
            Self::Wep | Self::Psk | Self::Sae => WifiSecurity::Password,
            Self::Enterprise => WifiSecurity::Enterprise,
        }
    }
}

struct InRange {
    path: OwnedObjectPath,
    ssid: String,
    strength: u8,
    key_management: KeyManagement,
}

pub(super) struct Wifi<'a> {
    bus: &'a Connection,
}

impl<'a> Wifi<'a> {
    pub(super) fn new(bus: &'a Connection) -> Self {
        Self { bus }
    }

    pub(super) async fn run(&self, command: WifiCommand) -> Result<WifiState, DaemonError> {
        match command {
            WifiCommand::Status => self.status().await,
            WifiCommand::SetEnabled { enabled } => self.set_enabled(enabled).await,
            WifiCommand::Scan => self.scan().await,
            WifiCommand::Connect { ssid, password } => self.connect(&ssid, password.as_ref()).await,
            WifiCommand::Forget { ssid } => self.forget(&ssid).await,
        }
    }

    async fn status(&self) -> Result<WifiState, DaemonError> {
        let manager = self.manager().await?;
        let enabled = manager.wireless_enabled().await.map_err(refused)?;
        let radio_available = manager.wireless_hardware_enabled().await.map_err(refused)?;
        let device = self.device(&manager).await?;
        let wireless = self.wireless(&device).await?;
        let active = wireless.active_access_point().await.map_err(refused)?;
        let saved = self.saved().await?;
        let mut networks: Vec<WifiNetwork> = Vec::new();
        for ap in self.in_range(&wireless).await? {
            let connected = ap.path == active;
            match networks.iter_mut().find(|network| network.ssid == ap.ssid) {
                Some(network) => {
                    network.strength = network.strength.max(ap.strength);
                    network.connected |= connected;
                }
                None => networks.push(WifiNetwork {
                    saved: saved.iter().any(|(_, ssid)| *ssid == ap.ssid),
                    ssid: ap.ssid,
                    strength: ap.strength,
                    security: ap.key_management.security(),
                    connected,
                }),
            }
        }
        networks.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then(b.strength.cmp(&a.strength))
                .then(a.ssid.cmp(&b.ssid))
        });
        Ok(WifiState {
            enabled,
            radio_available,
            networks,
        })
    }

    async fn set_enabled(&self, enabled: bool) -> Result<WifiState, DaemonError> {
        let manager = self.manager().await?;
        manager
            .set_wireless_enabled(enabled)
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn scan(&self) -> Result<WifiState, DaemonError> {
        let manager = self.manager().await?;
        let device = self.device(&manager).await?;
        self.wireless(&device)
            .await?
            .request_scan(HashMap::new())
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn connect(
        &self,
        ssid: &str,
        password: Option<&WifiPassword>,
    ) -> Result<WifiState, DaemonError> {
        let manager = self.manager().await?;
        let device = self.device(&manager).await?;
        let root = ObjectPath::from_static_str_unchecked("/");
        if let Some((saved, _)) = self
            .saved()
            .await?
            .into_iter()
            .find(|(_, name)| name == ssid)
        {
            manager
                .activate_connection(&saved, device.inner().path(), &root)
                .await
                .map_err(refused)?;
            return self.status().await;
        }
        let wireless = self.wireless(&device).await?;
        let ap = self
            .in_range(&wireless)
            .await?
            .into_iter()
            .filter(|ap| ap.ssid == ssid)
            .max_by_key(|ap| ap.strength)
            .ok_or_else(|| {
                failure(
                    "wifi_network_not_in_range",
                    format!("No network named {ssid} is in range. Scan again or move closer."),
                )
            })?;
        let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
        let key_management = match (ap.key_management, password) {
            (KeyManagement::Open, _) => None,
            (KeyManagement::Owe, _) => Some("owe"),
            (KeyManagement::Psk, Some(_)) => Some("wpa-psk"),
            (KeyManagement::Sae, Some(_)) => Some("sae"),
            (KeyManagement::Psk | KeyManagement::Sae, None) => {
                return Err(failure(
                    "wifi_password_required",
                    format!("{ssid} needs its password."),
                ))
            }
            (KeyManagement::Wep, _) => {
                return Err(failure(
                    "wifi_security_unsupported",
                    format!("{ssid} uses WEP, which no longer protects a network. Join another network."),
                ))
            }
            (KeyManagement::Enterprise, _) => {
                return Err(failure(
                    "wifi_security_unsupported",
                    format!("{ssid} is an enterprise (802.1X) network. Join it from the phone's own Wi-Fi settings for now."),
                ))
            }
        };
        if let Some(key_management) = key_management {
            let mut security = HashMap::from([("key-mgmt", Value::from(key_management))]);
            if let Some(password) = password.filter(|_| key_management != "owe") {
                security.insert("psk", Value::from(password.expose_secret()));
            }
            settings.insert("802-11-wireless-security", security);
        }
        manager
            .add_and_activate_connection(settings, device.inner().path(), &ap.path)
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn forget(&self, ssid: &str) -> Result<WifiState, DaemonError> {
        let saved: Vec<_> = self
            .saved()
            .await?
            .into_iter()
            .filter(|(_, name)| name == ssid)
            .collect();
        if saved.is_empty() {
            return Err(failure(
                "wifi_network_not_saved",
                format!("{ssid} is not a saved network."),
            ));
        }
        for (path, _) in saved {
            self.saved_connection(path)
                .await?
                .delete()
                .await
                .map_err(refused)?;
        }
        self.status().await
    }

    async fn manager(&self) -> Result<NetworkManagerProxy<'a>, DaemonError> {
        NetworkManagerProxy::new(self.bus).await.map_err(refused)
    }

    async fn device(
        &self,
        manager: &NetworkManagerProxy<'a>,
    ) -> Result<DeviceProxy<'a>, DaemonError> {
        for path in manager.get_devices().await.map_err(refused)? {
            let device = DeviceProxy::builder(self.bus)
                .path(path)
                .map_err(refused)?
                .build()
                .await
                .map_err(refused)?;
            if device.device_type().await.map_err(refused)? == DEVICE_TYPE_WIFI {
                return Ok(device);
            }
        }
        Err(failure(
            "wifi_absent",
            "This machine has no Wi-Fi adapter.".to_owned(),
        ))
    }

    async fn wireless(&self, device: &DeviceProxy<'a>) -> Result<WirelessProxy<'a>, DaemonError> {
        WirelessProxy::builder(self.bus)
            .path(device.inner().path().to_owned())
            .map_err(refused)?
            .build()
            .await
            .map_err(refused)
    }

    async fn in_range(&self, wireless: &WirelessProxy<'a>) -> Result<Vec<InRange>, DaemonError> {
        let mut found = Vec::new();
        for path in wireless.get_all_access_points().await.map_err(refused)? {
            let ap = AccessPointProxy::builder(self.bus)
                .path(path.clone())
                .map_err(refused)?
                .build()
                .await
                .map_err(refused)?;
            let ssid = String::from_utf8_lossy(&ap.ssid().await.map_err(refused)?).into_owned();
            // Hidden networks have no name to show or join by.
            if ssid.is_empty() {
                continue;
            }
            found.push(InRange {
                key_management: KeyManagement::of(
                    ap.flags().await.map_err(refused)?,
                    ap.wpa_flags().await.map_err(refused)?,
                    ap.rsn_flags().await.map_err(refused)?,
                ),
                strength: ap.strength().await.map_err(refused)?,
                ssid,
                path,
            });
        }
        Ok(found)
    }

    /// Saved Wi-Fi connections by network name.
    async fn saved(&self) -> Result<Vec<(OwnedObjectPath, String)>, DaemonError> {
        let settings = SettingsProxy::new(self.bus).await.map_err(refused)?;
        let mut saved = Vec::new();
        for path in settings.list_connections().await.map_err(refused)? {
            let values = self
                .saved_connection(path.clone())
                .await?
                .get_settings()
                .await
                .map_err(refused)?;
            let is_wifi = values
                .get("connection")
                .and_then(|connection| connection.get("type"))
                .and_then(|kind| String::try_from(kind.clone()).ok())
                .is_some_and(|kind| kind == "802-11-wireless");
            let ssid = values
                .get("802-11-wireless")
                .and_then(|wifi| wifi.get("ssid"))
                .and_then(|ssid| Vec::<u8>::try_from(ssid.clone()).ok());
            if let (true, Some(ssid)) = (is_wifi, ssid) {
                saved.push((path, String::from_utf8_lossy(&ssid).into_owned()));
            }
        }
        Ok(saved)
    }

    async fn saved_connection(
        &self,
        path: OwnedObjectPath,
    ) -> Result<SavedConnectionProxy<'a>, DaemonError> {
        SavedConnectionProxy::builder(self.bus)
            .path(path)
            .map_err(refused)?
            .build()
            .await
            .map_err(refused)
    }
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

/// NetworkManager's own refusal, named for the person; a permission refusal says how to grant it.
fn refused(error: zbus::Error) -> DaemonError {
    match &error {
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.NetworkManager.PermissionDenied" =>
        {
            failure(
                "device_permission_denied",
                "This machine does not let Chariox change Wi-Fi. Install the Chariox device permission rule for the kernel's user (/etc/polkit-1/rules.d/50-chariox-device.rules).".to_owned(),
            )
        }
        zbus::Error::MethodError(name, Some(detail), _)
            if name.as_str().starts_with(SERVICE) =>
        {
            failure("wifi_refused", format!("NetworkManager refused: {detail}"))
        }
        _ => failure(
            "wifi_unavailable",
            format!("NetworkManager does not answer ({error})."),
        ),
    }
}
