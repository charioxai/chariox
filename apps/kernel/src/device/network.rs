//! Wi-Fi through NetworkManager, the service the phone shell's own Wi-Fi panel uses: the same radio
//! switch, the same networks in range and the same saved networks.
use super::signals::{Place, Watched};
use super::{
    error_name, log_debug, log_warn, properties, refusal_name, timed_out, uncached, vanished,
};
use crate::error::DaemonError;
use crate::local::{WifiCommand, WifiNetwork, WifiSecurity, WifiState};
use futures_util::StreamExt as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const MANAGER: &str = "/org/freedesktop/NetworkManager";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE_CONNECTION: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SCAN_NOT_ALLOWED: &str = "org.freedesktop.NetworkManager.Device.NotAllowed";
const SECURITY: &str = "802-11-wireless-security";
const DEVICE_TYPE_WIFI: u32 = 2;
// NMDeviceState.
const DEVICE_PREPARE: u32 = 40;
const DEVICE_CONFIG: u32 = 50;
const DEVICE_NEED_AUTH: u32 = 60;
const DEVICE_IP_CONFIG: u32 = 70;
const DEVICE_IP_CHECK: u32 = 80;
const DEVICE_SECONDARIES: u32 = 90;
const DEVICE_ACTIVATED: u32 = 100;
const DEVICE_FAILED: u32 = 120;
// NMDeviceStateReason.
const REASON_NO_SECRETS: u32 = 7;
const REASON_SUPPLICANT_DISCONNECT: u32 = 8;
const REASON_SSID_NOT_FOUND: u32 = 53;
// NM80211ApFlags / NM80211ApSecurityFlags.
const AP_PRIVACY: u32 = 0x1;
const KEY_MGMT_PSK: u32 = 0x100;
const KEY_MGMT_802_1X: u32 = 0x200;
const KEY_MGMT_SAE: u32 = 0x400;
const KEY_MGMT_OWE: u32 = 0x800;

// NMConnectivityState: what NetworkManager's own check of the internet found.
const CONNECTIVITY_UNKNOWN: u32 = 0;
const CONNECTIVITY_FULL: u32 = 4;
// NMState.
const STATE_CONNECTED_GLOBAL: u32 = 70;
const KERNEL_LOG_PATH: &str = "/dev/kmsg";
const LINK_HEALTH_PATH: &str = "/run/chariox/link-health.json";
const SAVED_KEY_AUTH_ATTEMPTS: usize = 3;
const LINK_HEALTH_SELF_DISCONNECT_POLLS: usize = 4;
const LINK_HEALTH_SELF_DISCONNECT_STEP: Duration = Duration::from_millis(25);

static KMSG_OPEN_WARNED: AtomicBool = AtomicBool::new(false);

type SelfDisconnectHook = Arc<dyn Fn() -> Option<Option<String>> + Send + Sync>;

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

/// NetworkManager says each change of what it reaches and of its devices on its own object.
pub(super) const WATCHED: Watched = Watched {
    service: super::NETWORK,
    objects: Place::At(MANAGER),
    properties: &[(SERVICE, &["Connectivity", "State", "Devices"])],
    levels: &[],
    signals: &[(SERVICE, "DeviceAdded")],
    object_manager: None,
};

/// What the Wi-Fi panel shows: the switch, the networks in range with their strength, the one
/// that is joined and the saved ones. An access point reports its strength all the time.
pub(super) const PANEL: &[Watched] = &[Watched {
    service: super::NETWORK,
    objects: Place::Under(MANAGER),
    properties: &[
        (SERVICE, &["WirelessEnabled", "WirelessHardwareEnabled"]),
        (
            "org.freedesktop.NetworkManager.Device",
            &["ActiveConnection", "State"],
        ),
        (
            "org.freedesktop.NetworkManager.Device.Wireless",
            &["AccessPoints", "ActiveAccessPoint"],
        ),
        ("org.freedesktop.NetworkManager.Settings", &["Connections"]),
    ],
    levels: &[(ACCESS_POINT, "Strength")],
    signals: &[],
    object_manager: None,
}];

/// Whether the machine reaches the internet, over any connection: what NetworkManager's check
/// found, and where that check is switched off, whether a connection with a route to the
/// internet is up. A sign-in page or a network without internet is not online. `None` while
/// NetworkManager does not answer.
pub(super) async fn online(bus: &Connection) -> Option<bool> {
    let manager = OwnedObjectPath::from(ObjectPath::from_static_str_unchecked(MANAGER));
    let manager = properties(bus, SERVICE, &manager, SERVICE)
        .await
        .map_err(|error| {
            log_debug(
                "NetworkManager does not say what it reaches",
                serde_json::json!({"error": error_name(&error)}),
            );
        })
        .ok()?;
    let number = |name: &str| {
        manager
            .get(name)
            .and_then(|value| value.downcast_ref::<u32>().ok())
            .unwrap_or(0)
    };
    Some(match number("Connectivity") {
        CONNECTIVITY_FULL => true,
        CONNECTIVITY_UNKNOWN => number("State") == STATE_CONNECTED_GLOBAL,
        _ => false,
    })
}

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
    fn deactivate_connection(&self, active_connection: &ObjectPath<'_>) -> zbus::Result<()>;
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
    // Named apart from the change notification zbus generates for the `State` property.
    #[zbus(signal, name = "StateChanged")]
    fn device_state_changed(&self, new_state: u32, old_state: u32, reason: u32)
        -> zbus::Result<()>;
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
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
    fn get_settings(&self) -> zbus::Result<SettingsMap>;
    fn update(&self, properties: &SettingsMap) -> zbus::Result<()>;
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

    /// The key management a saved profile names, for a joined network no scan lists.
    fn of_profile(settings: &SettingsMap) -> Self {
        let key_mgmt = settings
            .get("802-11-wireless-security")
            .and_then(|security| security.get("key-mgmt"))
            .and_then(|value| value.downcast_ref::<&str>().ok().map(str::to_owned));
        match key_mgmt.as_deref() {
            None => Self::Open,
            Some("wpa-psk") => Self::Psk,
            Some("sae") => Self::Sae,
            Some("owe") => Self::Owe,
            Some("none") => Self::Wep,
            Some(_) => Self::Enterprise,
        }
    }

    fn security(self) -> WifiSecurity {
        match self {
            Self::Open | Self::Owe => WifiSecurity::Open,
            Self::Wep | Self::Psk | Self::Sae => WifiSecurity::Password,
            Self::Enterprise => WifiSecurity::Enterprise,
        }
    }

    /// What a join writes about this network's security: nothing for an open network, or why
    /// the network cannot be joined this way.
    fn join_security<'p>(
        self,
        ssid: &str,
        password: Option<&'p str>,
    ) -> Result<Option<Security<'p>>, DaemonError> {
        let key_mgmt = match (self, password) {
            (Self::Wep, _) => {
                return Err(failure(
                    "wifi_security_unsupported",
                    format!("{ssid} uses WEP, which no longer protects a network. Join another network."),
                ))
            }
            (Self::Enterprise, _) => {
                return Err(failure(
                    "wifi_security_unsupported",
                    format!("{ssid} is an enterprise (802.1X) network. Join it from the phone's own Wi-Fi settings for now."),
                ))
            }
            (Self::Open | Self::Owe, Some(_)) => {
                return Err(failure(
                    "wifi_password_not_needed",
                    format!("{ssid} is an open network and takes no password. Join it without one."),
                ))
            }
            (Self::Psk | Self::Sae, None) => {
                return Err(failure(
                    "wifi_password_required",
                    format!("{ssid} needs its password."),
                ))
            }
            (Self::Open, None) => return Ok(None),
            (Self::Owe, None) => "owe",
            (Self::Psk, Some(_)) => "wpa-psk",
            (Self::Sae, Some(_)) => "sae",
        };
        Ok(Some(Security { key_mgmt, password }))
    }
}

/// The `802-11-wireless-security` section of a profile, as a join writes it.
struct Security<'p> {
    key_mgmt: &'static str,
    password: Option<&'p str>,
}

impl Security<'_> {
    fn entries(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let password = self.password.map(|password| ("psk", password));
        std::iter::once(("key-mgmt", self.key_mgmt)).chain(password)
    }
}

#[derive(Clone)]
struct InRange {
    path: OwnedObjectPath,
    ssid: String,
    strength: u8,
    key_management: KeyManagement,
    hw_address: Option<String>,
}

/// One access point per network name: the strongest, which is the one a join uses, so its
/// security is the network's. The first listed wins among equals.
fn strongest(found: Vec<InRange>) -> Vec<InRange> {
    let mut networks: Vec<InRange> = Vec::new();
    for ap in found {
        match networks.iter_mut().find(|network| network.ssid == ap.ssid) {
            Some(network) if ap.strength > network.strength => *network = ap,
            Some(_) => {}
            None => networks.push(ap),
        }
    }
    networks
}

/// Resolve the name before looking up a saved profile. Two access points for one
/// SSID are fine, but two distinct SSIDs differing only by case are ambiguous.
fn select_network<'a>(
    ssid: &str,
    networks: &'a [InRange],
    exact: bool,
) -> Result<&'a InRange, DaemonError> {
    if exact {
        return networks
            .iter()
            .find(|ap| ap.ssid == ssid)
            .ok_or_else(|| not_in_range(ssid));
    }
    let wanted = ssid.to_lowercase();
    let matches: Vec<_> = networks
        .iter()
        .filter(|ap| ap.ssid.to_lowercase() == wanted)
        .collect();
    match matches.as_slice() {
        [ap] => Ok(*ap),
        [] => {
            let Some(closest) = networks
                .iter()
                .min_by_key(|ap| strsim::levenshtein(&ap.ssid.to_lowercase(), &wanted))
            else {
                return Err(not_in_range(ssid));
            };
            Err(failure("wifi_network_not_in_range", format!(
                "No network named {ssid} is in range. The closest name is {}. Scan again or move closer.", closest.ssid
            )))
        }
        _ => {
            let mut names: Vec<_> = matches.iter().map(|ap| ap.ssid.as_str()).collect();
            names.sort_unstable();
            Err(failure(
                "wifi_network_ambiguous",
                format!(
                    "Several networks match {ssid}: {}. Check the network names and scan again.",
                    names.join(", ")
                ),
            ))
        }
    }
}

/// A saved network the phone joins as a client. A hotspot the phone itself makes is saved under
/// a network name too, and is not one of these.
struct Saved {
    path: OwnedObjectPath,
    id: Option<String>,
    ssid: String,
    /// When the phone last joined it, in seconds since 1970; zero if it never has.
    last_used: u64,
    settings: SettingsMap,
}

// A Vault use is bound to the exact SSID. Lossy decoding would give
// distinct byte strings the same credential and saved profile.
fn network_name(raw: &OwnedValue) -> Option<String> {
    let bytes = Vec::<u8>::try_from(raw.clone()).ok()?;
    String::from_utf8(bytes)
        .ok()
        .filter(|name| !name.is_empty())
}

impl Saved {
    fn latest<'a>(profiles: &'a [Self], ssid: &str) -> Option<&'a Self> {
        profiles
            .iter()
            .filter(|profile| profile.ssid == ssid)
            .max_by_key(|profile| profile.last_used)
    }

    fn read(path: OwnedObjectPath, settings: SettingsMap) -> Option<Self> {
        let text = |section: &str, key: &str| {
            settings
                .get(section)
                .and_then(|values| values.get(key))
                .and_then(|value| value.downcast_ref::<&str>().ok())
        };
        if text("connection", "type") != Some("802-11-wireless") {
            return None;
        }
        // A profile without a mode is an infrastructure one.
        if !matches!(
            text("802-11-wireless", "mode"),
            None | Some("infrastructure")
        ) {
            return None;
        }
        let ssid = settings
            .get("802-11-wireless")
            .and_then(|wifi| wifi.get("ssid"))
            .and_then(network_name)?;
        let id = text("connection", "id").map(str::to_owned);
        let last_used = settings
            .get("connection")
            .and_then(|connection| connection.get("timestamp"))
            .and_then(|timestamp| timestamp.downcast_ref::<u64>().ok())
            .unwrap_or(0);
        Some(Self {
            path,
            id,
            ssid,
            last_used,
            settings,
        })
    }
}

/// A join NetworkManager has started.
struct Join {
    active: OwnedObjectPath,
    /// The profile this join created, for a network that was not saved.
    created: Option<OwnedObjectPath>,
}

/// Failure reason while waiting for a Wi-Fi join to activate.
enum JoinError {
    /// NetworkManager entered `need-auth` (`supplicant-disconnect`) or `failed` (`no-secrets`).
    AuthRejected,
    Other(DaemonError),
}

/// Follows `/dev/kmsg` during a Wi-Fi join to tell apart a kernel self-disconnect
/// (corrupt beacon / mode change, where no key was checked) from a real wrong password.
struct KernelLogWatch {
    #[cfg(target_os = "linux")]
    file: Option<std::fs::File>,
}

impl KernelLogWatch {
    fn open(path: &Path) -> Self {
        #[cfg(target_os = "linux")]
        {
            use std::io::{Seek, SeekFrom};
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut file = match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(path)
            {
                Ok(f) => Some(f),
                Err(error) => {
                    if !KMSG_OPEN_WARNED.swap(true, Ordering::Relaxed) {
                        log_warn(
                            "Cannot read kernel log for Wi-Fi self-disconnect checks; using link-health.json when available",
                            serde_json::json!({"error": error.kind().to_string()}),
                        );
                    }
                    None
                }
            };
            if let Some(ref mut f) = file {
                let _ = f.seek(SeekFrom::End(0));
            }
            Self { file }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            Self {}
        }
    }

    fn is_available(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.file.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn drain_self_disconnect(&mut self) -> Option<Option<String>> {
        #[cfg(target_os = "linux")]
        {
            use std::io::Read as _;
            let file = self.file.as_mut()?;
            let mut records = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        if let Some((_, msg)) = text.split_once(';') {
                            records.push(msg.lines().next().unwrap_or("").to_owned());
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            let refs: Vec<&str> = records.iter().map(String::as_str).collect();
            parse_kernel_self_disconnect(&refs)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

fn extract_bssid(line: &str) -> Option<String> {
    const PREFIXES: &[&str] = &[
        "associating to AP ",
        "associate with ",
        "authenticate with ",
        "RX AssocResp from ",
        "RX ReassocResp from ",
    ];
    for prefix in PREFIXES {
        if let Some(rest) = line.split_once(prefix).map(|(_, tail)| tail) {
            let token = rest.split_whitespace().next()?;
            if token.len() == 17
                && token.as_bytes().iter().enumerate().all(|(i, b)| {
                    if i % 3 == 2 {
                        *b == b':'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                return Some(token.to_ascii_uppercase());
            }
        }
    }
    None
}

/// Returns `Some(bssid)` when mac80211 disconnected by itself after a damaged beacon (no key was checked).
pub(super) fn parse_kernel_self_disconnect(lines: &[&str]) -> Option<Option<String>> {
    let mut last_bssid: Option<String> = None;
    let mut self_disconnect = false;
    let mut self_disconnect_bssid: Option<String> = None;
    for line in lines {
        if let Some(bssid) = extract_bssid(line) {
            last_bssid = Some(bssid);
        }
        if line.contains("appears to change mode") && line.contains("disconnect") {
            self_disconnect = true;
            self_disconnect_bssid = last_bssid.clone();
        }
    }
    self_disconnect.then_some(self_disconnect_bssid)
}

fn epoch_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn link_health_self_disconnect(path: &Path, since_ms: u64) -> Option<(u64, Option<String>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let at_ms = value.get("wifi_self_disconnect_at_ms")?.as_u64()?;
    if at_ms < since_ms {
        return None;
    }
    let bssid = value
        .get("wifi_self_disconnect_bssid")
        .and_then(|field| field.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);
    Some((at_ms, bssid))
}

fn link_health_asks_password(path: &Path, ssid: &str, profile_id: Option<&str>) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    if !value
        .get("wifi_auth_ask")
        .and_then(|field| field.as_bool())
        .unwrap_or(false)
    {
        return false;
    }
    match value
        .get("wifi_auth_ask_connection")
        .and_then(|field| field.as_str())
    {
        Some(conn) => conn == ssid || profile_id == Some(conn),
        None => true,
    }
}

pub(super) struct Wifi<'a> {
    bus: &'a Connection,
    join_wait: Duration,
    kmsg_path: PathBuf,
    link_health_path: PathBuf,
    self_disconnect_hook: Option<SelfDisconnectHook>,
}

impl<'a> Wifi<'a> {
    pub(super) fn new(bus: &'a Connection, join_wait: Duration) -> Self {
        Self {
            bus,
            join_wait,
            kmsg_path: PathBuf::from(KERNEL_LOG_PATH),
            link_health_path: PathBuf::from(LINK_HEALTH_PATH),
            self_disconnect_hook: None,
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_hooks(
        mut self,
        link_health_path: PathBuf,
        self_disconnect_hook: Option<SelfDisconnectHook>,
    ) -> Self {
        self.link_health_path = link_health_path;
        self.self_disconnect_hook = self_disconnect_hook;
        self
    }

    #[cfg(test)]
    pub(super) fn with_kmsg_path(mut self, kmsg_path: PathBuf) -> Self {
        self.kmsg_path = kmsg_path;
        self
    }

    async fn check_self_disconnect(
        &self,
        watch: &mut KernelLogWatch,
        since_ms: &mut u64,
    ) -> Option<Option<String>> {
        if let Some(hook) = &self.self_disconnect_hook {
            return hook();
        }
        // Only consult link-health.json when /dev/kmsg cannot be opened (e.g. dmesg_restrict=1);
        // otherwise an attempt-1 self-disconnect already drained from /dev/kmsg would be read a
        // second time from link-health.json and mask a real wrong password on attempt 2.
        if watch.is_available() {
            return watch.drain_self_disconnect();
        }
        if let Some((at_ms, bssid)) = link_health_self_disconnect(&self.link_health_path, *since_ms)
        {
            *since_ms = at_ms.saturating_add(1);
            return Some(bssid);
        }
        // Under kernel.dmesg_restrict=1, chariox-link-watch (root) publishes kernel self-disconnects
        // into link-health.json on the same D-Bus signal; wait briefly for its atomic replace.
        if self.link_health_path.exists() {
            for _ in 0..LINK_HEALTH_SELF_DISCONNECT_POLLS {
                tokio::time::sleep(LINK_HEALTH_SELF_DISCONNECT_STEP).await;
                if let Some((at_ms, bssid)) =
                    link_health_self_disconnect(&self.link_health_path, *since_ms)
                {
                    *since_ms = at_ms.saturating_add(1);
                    return Some(bssid);
                }
            }
        }
        None
    }

    pub(super) async fn run<F>(
        &self,
        command: WifiCommand,
        password: impl FnOnce(String, Option<String>) -> F,
    ) -> Result<WifiState, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        match command {
            WifiCommand::Status {} => self.status().await,
            WifiCommand::SetEnabled { enabled } => self.set_enabled(enabled).await,
            WifiCommand::Scan {} => self.scan().await,
            WifiCommand::Connect {
                ssid,
                selection_id,
                password_ref,
                request_password,
            } => {
                self.connect(
                    &ssid,
                    selection_id.is_some(),
                    password_ref,
                    request_password,
                    password,
                )
                .await
            }
            WifiCommand::Forget { ssid } => self.forget(&ssid).await,
        }
    }

    async fn status(&self) -> Result<WifiState, DaemonError> {
        let manager = self.manager().await?;
        let enabled = manager.wireless_enabled().await.map_err(refused)?;
        let radio_available = manager.wireless_hardware_enabled().await.map_err(refused)?;
        let device = self.device(&manager).await?;
        let wireless = self.wireless(&device).await?;
        // NetworkManager names the access point as soon as a join starts; the network is joined
        // only once the device is activated.
        let active = if device.state().await.map_err(refused)? == DEVICE_ACTIVATED {
            Some(wireless.active_access_point().await.map_err(refused)?)
        } else {
            None
        };
        let saved = self.saved().await?;
        let mut in_range = self.in_range(&wireless).await?;
        let listed = active
            .as_ref()
            .and_then(|active| in_range.iter().find(|ap| ap.path == *active))
            .map(|ap| ap.ssid.clone());
        let joined = match (active, listed) {
            (None, _) => None,
            (Some(_), Some(ssid)) => Some(ssid),
            // After a roam between access points of one network NetworkManager can keep the device
            // activated while it names an access point it does not list, or none ("/"). Read the
            // named one, else take the network of the profile the device has up, so the joined
            // network stays joined (row 1483).
            (Some(active), None) => match self.unlisted_access_point(active).await? {
                Some(ap) => {
                    let ssid = ap.ssid.clone();
                    in_range.push(ap);
                    Some(ssid)
                }
                None => match self.joined_profile(&device, &saved).await? {
                    Some(profile) => {
                        if !in_range.iter().any(|ap| ap.ssid == profile.ssid) {
                            in_range.push(InRange {
                                path: OwnedObjectPath::from(ObjectPath::from_static_str_unchecked(
                                    "/",
                                )),
                                ssid: profile.ssid.clone(),
                                strength: 0,
                                key_management: KeyManagement::of_profile(&profile.settings),
                                hw_address: None,
                            });
                        }
                        Some(profile.ssid.clone())
                    }
                    None => None,
                },
            },
        };
        let mut networks: Vec<WifiNetwork> = strongest(in_range)
            .into_iter()
            .map(|ap| WifiNetwork {
                saved: saved.iter().any(|profile| profile.ssid == ap.ssid),
                connected: joined.as_deref() == Some(ap.ssid.as_str()),
                strength: ap.strength,
                security: ap.key_management.security(),
                ssid: ap.ssid,
            })
            .collect();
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
        if !manager.wireless_enabled().await.map_err(refused)? {
            return Err(failure(
                "wifi_off",
                "Wi-Fi is off. Turn it on, then scan.".to_owned(),
            ));
        }
        let device = self.device(&manager).await?;
        let scan = self
            .wireless(&device)
            .await?
            .request_scan(HashMap::new())
            .await;
        match scan {
            Ok(()) => {}
            // NetworkManager refuses a scan while one runs or just ran: the networks that scan
            // found are the answer.
            Err(error) if refusal_name(&error).as_deref() == Some(SCAN_NOT_ALLOWED) => {}
            Err(error) => return Err(refused(error)),
        }
        self.status().await
    }

    async fn connect<F>(
        &self,
        ssid: &str,
        exact: bool,
        password_ref: Option<String>,
        request_password: bool,
        resolve: impl FnOnce(String, Option<String>) -> F,
    ) -> Result<WifiState, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        let manager = self.manager().await?;
        let device = self.device(&manager).await?;
        let wireless = self.wireless(&device).await?;
        let scanned = self.in_range(&wireless).await?;
        let previous_ap = wireless.active_access_point().await.map_err(refused)?;
        let previous_name = scanned
            .iter()
            .find(|ap| ap.path == previous_ap)
            .map(|ap| ap.ssid.clone());
        let networks = strongest(scanned.clone());
        let ap = select_network(ssid, &networks, exact)?;
        let ssid = ap.ssid.as_str();
        let mut same_ssid_aps: Vec<InRange> = scanned
            .into_iter()
            .filter(|candidate| candidate.ssid == ssid)
            .collect();
        same_ssid_aps.sort_by_key(|ap| std::cmp::Reverse(ap.strength));
        let mut profiles = self.saved().await?;
        let saved = Saved::latest(&profiles, ssid);
        // Only ask for a secret once we know the exact network and its security.
        let secret = if matches!(ap.key_management, KeyManagement::Psk | KeyManagement::Sae)
            && (request_password || password_ref.is_some() || saved.is_none())
        {
            let supplied = password_ref.is_some();
            let value = resolve(ssid.to_owned(), password_ref).await?;
            if supplied && value.is_none() {
                return Err(failure(
                    "wifi_password_required",
                    format!("Choose a Vault password for {ssid}."),
                ));
            }
            value
        } else {
            if request_password || password_ref.is_some() {
                ap.key_management.join_security(ssid, Some(""))?;
            }
            None
        };
        // A shared card can remain open while the owner switches networks or
        // forgets a profile. Never use a stale D-Bus path for a fresh secret.
        if secret.is_some() {
            let refreshed_scan = self.in_range(&wireless).await?;
            let current = strongest(refreshed_scan.clone());
            let selected = select_network(ssid, &current, exact)?;
            let refreshed = self.saved().await?;
            if selected.ssid != ssid
                || selected.path != ap.path
                || selected.key_management != ap.key_management
                || wireless.active_access_point().await.map_err(refused)? != previous_ap
                || Saved::latest(&refreshed, ssid).map(|p| &p.path) != saved.map(|p| &p.path)
            {
                return Err(failure(
                    "wifi_network_changed",
                    "Wi-Fi changed while waiting for the password. Check the network and join again.".into(),
                ));
            }
            same_ssid_aps = refreshed_scan
                .into_iter()
                .filter(|candidate| candidate.ssid == ssid)
                .collect();
            same_ssid_aps.sort_by_key(|ap| std::cmp::Reverse(ap.strength));
            profiles = refreshed;
        }
        let saved = Saved::latest(&profiles, ssid);
        let password = secret.as_ref().map(|value| value.as_str());
        let root = ObjectPath::from_static_str_unchecked("/");
        let mut self_disconnect_since_ms = epoch_ms_now();
        let mut kmsg = KernelLogWatch::open(&self.kmsg_path);
        let (join, mut changes) = match saved {
            Some(profile) => {
                // A password is for a network in range, whose security says how it is used.
                let security = match password {
                    Some(_) => ap.key_management.join_security(ssid, password)?,
                    None => None,
                };
                let changes = self.changes(&device).await?;
                if let Some(security) = security {
                    self.set_security(profile, &security).await?;
                }
                let active = manager
                    .activate_connection(&profile.path, device.inner().path(), &root)
                    .await
                    .map_err(refused)?;
                let join = Join {
                    active,
                    created: None,
                };
                (join, changes)
            }
            None => {
                let security = ap.key_management.join_security(ssid, password)?;
                let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
                if let Some(security) = &security {
                    let section = security
                        .entries()
                        .map(|(key, value)| (key, Value::from(value)))
                        .collect();
                    settings.insert(SECURITY, section);
                }
                let changes = self.changes(&device).await?;
                let (created, active) = manager
                    .add_and_activate_connection(settings, device.inner().path(), &ap.path)
                    .await
                    .map_err(refused)?;
                let join = Join {
                    active,
                    created: Some(created),
                };
                (join, changes)
            }
        };
        let first = self.joined(&device, &mut changes, &join.active, ssid).await;
        if let Err(err) = first {
            let attempt1_ap = wireless.active_access_point().await.ok();
            self.end_attempt(&manager, join).await;
            let mut tried_paths: Vec<OwnedObjectPath> = if saved.is_none() {
                vec![ap.path.clone()]
            } else {
                Vec::new()
            };
            let mut failed_bssids: Vec<String> = Vec::new();
            let mut non_self_failures: usize = 0;
            let mut succeeded = false;
            let use_saved_key = saved.is_some() && password.is_none();
            let saved_worked_before = saved.is_some_and(|p| p.last_used > 0);

            let mut current_err = err;
            loop {
                match current_err {
                    JoinError::AuthRejected => {}
                    JoinError::Other(other) => return Err(other),
                }

                if let Some(bad_bssid) = self
                    .check_self_disconnect(&mut kmsg, &mut self_disconnect_since_ms)
                    .await
                {
                    if let Some(bssid) = bad_bssid.filter(|b| !failed_bssids.contains(b)) {
                        failed_bssids.push(bssid);
                    }
                    // Try the other half (another AP of the same SSID) first; never report wrong password.
                    let next_ap = same_ssid_aps
                        .iter()
                        .find(|candidate| {
                            !tried_paths.contains(&candidate.path)
                                && !candidate
                                    .hw_address
                                    .as_ref()
                                    .is_some_and(|hw| failed_bssids.contains(hw))
                        })
                        .cloned();
                    let Some(candidate) = next_ap else {
                        return Err(failure(
                            "wifi_join_failed",
                            format!(
                                "The access point for {ssid} disconnected during setup. Try again."
                            ),
                        ));
                    };
                    tried_paths.push(candidate.path.clone());
                    let (retry_join, mut retry_changes) = self
                        .start_retry(&manager, &device, saved, &candidate, ssid, password)
                        .await?;
                    match self
                        .joined(&device, &mut retry_changes, &retry_join.active, ssid)
                        .await
                    {
                        Ok(()) => {
                            succeeded = true;
                            break;
                        }
                        Err(next_err) => {
                            self.end_attempt(&manager, retry_join).await;
                            current_err = next_err;
                            continue;
                        }
                    }
                }

                // Not a kernel self-disconnect: for a saved key that has worked before, retry up to 3
                // failed handshakes (other half first if available) before asking for a new password.
                non_self_failures += 1;
                let already_asked = link_health_asks_password(
                    &self.link_health_path,
                    ssid,
                    saved.and_then(|p| p.id.as_deref()),
                );
                if use_saved_key
                    && saved_worked_before
                    && !already_asked
                    && non_self_failures < SAVED_KEY_AUTH_ATTEMPTS
                {
                    let eligible = |candidate: &&InRange| {
                        !tried_paths.contains(&candidate.path)
                            && !candidate
                                .hw_address
                                .as_ref()
                                .is_some_and(|hw| failed_bssids.contains(hw))
                    };
                    let prefer_other = if tried_paths.is_empty() {
                        attempt1_ap.as_ref().and_then(|first_ap| {
                            same_ssid_aps.iter().find(|candidate| {
                                eligible(candidate) && candidate.path != *first_ap
                            })
                        })
                    } else {
                        None
                    };
                    let next_ap = prefer_other
                        .or_else(|| same_ssid_aps.iter().find(eligible))
                        .cloned();
                    let target = if let Some(candidate) = next_ap {
                        tried_paths.push(candidate.path.clone());
                        Some(candidate)
                    } else {
                        None
                    };
                    let mut retry_changes = self.changes(&device).await?;
                    let specific = target
                        .as_ref()
                        .map(|c| c.path.as_ref())
                        .unwrap_or_else(|| root.clone());
                    let active = manager
                        .activate_connection(
                            &saved.expect("use_saved_key implies saved").path,
                            device.inner().path(),
                            &specific,
                        )
                        .await
                        .map_err(refused)?;
                    let retry_join = Join {
                        active,
                        created: None,
                    };
                    match self
                        .joined(&device, &mut retry_changes, &retry_join.active, ssid)
                        .await
                    {
                        Ok(()) => {
                            succeeded = true;
                            break;
                        }
                        Err(next_err) => {
                            self.end_attempt(&manager, retry_join).await;
                            current_err = next_err;
                            continue;
                        }
                    }
                }
                break;
            }

            if !succeeded {
                if let Some(previous) = previous_name
                    .as_deref()
                    .filter(|name| *name != ssid)
                    .and_then(|name| Saved::latest(&profiles, name))
                {
                    // Do not replace a connection the owner has since made elsewhere.
                    if device.state().await.map_err(refused)? != DEVICE_ACTIVATED {
                        if let Err(error) = manager
                            .activate_connection(&previous.path, device.inner().path(), &root)
                            .await
                        {
                            log_warn(
                                "Could not reconnect to the previous Wi-Fi network",
                                serde_json::json!({"error": error_name(&error)}),
                            );
                            return Err(failure(
                                "wifi_password_wrong",
                                format!("Wrong password for {ssid}. Reconnect to your previous network or try again."),
                            ));
                        }
                    }
                }
                return Err(failure(
                    "wifi_password_wrong",
                    format!("Wrong password for {ssid}. Try again."),
                ));
            }
        }
        self.status().await
    }

    async fn start_retry(
        &self,
        manager: &NetworkManagerProxy<'a>,
        device: &DeviceProxy<'a>,
        saved: Option<&Saved>,
        candidate: &InRange,
        ssid: &str,
        password: Option<&str>,
    ) -> Result<(Join, StateChangedStream), DaemonError> {
        let changes = self.changes(device).await?;
        match saved {
            Some(profile) => {
                let active = manager
                    .activate_connection(&profile.path, device.inner().path(), &candidate.path)
                    .await
                    .map_err(refused)?;
                Ok((
                    Join {
                        active,
                        created: None,
                    },
                    changes,
                ))
            }
            None => {
                let security = candidate.key_management.join_security(ssid, password)?;
                let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
                if let Some(security) = &security {
                    let section = security
                        .entries()
                        .map(|(key, value)| (key, Value::from(value)))
                        .collect();
                    settings.insert(SECURITY, section);
                }
                let (created, active) = manager
                    .add_and_activate_connection(settings, device.inner().path(), &candidate.path)
                    .await
                    .map_err(refused)?;
                Ok((
                    Join {
                        active,
                        created: Some(created),
                    },
                    changes,
                ))
            }
        }
    }

    /// The device's state changes from now on. A join subscribes before it starts, so no step
    /// of it is missed, and the reason a failed join ends with is still there to read.
    async fn changes(&self, device: &DeviceProxy<'a>) -> Result<StateChangedStream, DaemonError> {
        device.receive_device_state_changed().await.map_err(refused)
    }

    /// Waits until the device is on the network through `active`, or says why it is not.
    async fn joined(
        &self,
        device: &DeviceProxy<'a>,
        changes: &mut StateChangedStream,
        active: &OwnedObjectPath,
        ssid: &str,
    ) -> Result<(), JoinError> {
        let deadline = tokio::time::Instant::now() + self.join_wait;
        // Trailing teardown signals (need-auth/failed) from an earlier attempt can arrive before
        // this attempt enters PREPARE/CONFIG; wait until this attempt makes progress before acting
        // on failure states.
        let mut saw_attempt = false;
        loop {
            let change = match tokio::time::timeout_at(deadline, changes.next()).await {
                Ok(Some(change)) => change,
                Ok(None) => {
                    return Err(JoinError::Other(failure(
                        "wifi_unavailable",
                        "NetworkManager stopped answering while joining. Try again.".to_owned(),
                    )))
                }
                Err(_) => {
                    return Err(JoinError::Other(failure(
                        "wifi_join_timeout",
                        format!(
                            "{ssid} did not let the phone join in time. Move closer and try again."
                        ),
                    )))
                }
            };
            let change = change.args().map_err(|e| JoinError::Other(refused(e)))?;
            match (change.new_state, change.reason) {
                (
                    DEVICE_PREPARE | DEVICE_CONFIG | DEVICE_IP_CONFIG | DEVICE_IP_CHECK
                    | DEVICE_SECONDARIES,
                    _,
                ) => {
                    saw_attempt = true;
                }
                (DEVICE_ACTIVATED, _) => {
                    if device
                        .active_connection()
                        .await
                        .map_err(|e| JoinError::Other(refused(e)))?
                        == *active
                    {
                        return Ok(());
                    }
                }
                // NetworkManager is asking for another password, or found nobody to ask.
                (DEVICE_NEED_AUTH, REASON_SUPPLICANT_DISCONNECT)
                | (DEVICE_FAILED, REASON_NO_SECRETS)
                    if saw_attempt =>
                {
                    return Err(JoinError::AuthRejected)
                }
                (DEVICE_FAILED, REASON_SSID_NOT_FOUND) if saw_attempt => {
                    return Err(JoinError::Other(not_in_range(ssid)))
                }
                (DEVICE_FAILED, reason) if saw_attempt => {
                    log_warn(
                        "NetworkManager could not join the Wi-Fi network",
                        serde_json::json!({"reason": reason}),
                    );
                    return Err(JoinError::Other(failure(
                        "wifi_join_failed",
                        format!("The phone could not join {ssid}. Move closer and try again."),
                    )));
                }
                _ => {}
            }
        }
    }

    /// Ends a join that did not work, so nothing of it stays behind. As `nmcli` does, a first
    /// join leaves no saved network; deleting its profile also ends the attempt. For a saved
    /// network the attempt itself is ended: NetworkManager may still be asking the phone shell
    /// for a password.
    async fn end_attempt(&self, manager: &NetworkManagerProxy<'a>, join: Join) {
        match join.created {
            Some(created) => {
                let deleted = async { self.profile(created).await?.delete().await };
                if let Err(error) = deleted.await {
                    log_warn(
                        "the profile of a failed Wi-Fi join stays saved",
                        serde_json::json!({"error": error_name(&error)}),
                    );
                }
            }
            None => {
                if let Err(error) = manager.deactivate_connection(&join.active).await {
                    // NetworkManager ends a failed attempt itself; only a waiting one is left.
                    log_debug(
                        "the failed Wi-Fi join was already over",
                        serde_json::json!({"error": error_name(&error)}),
                    );
                }
            }
        }
    }

    /// Replaces the password of a saved network. `GetSettings` leaves secrets out, so the
    /// update carries the profile as saved plus the new password.
    async fn set_security(
        &self,
        profile: &Saved,
        security: &Security<'_>,
    ) -> Result<(), DaemonError> {
        let mut settings = profile.settings.clone();
        let section = settings.entry(SECURITY.to_owned()).or_default();
        for (key, value) in security.entries() {
            let value =
                OwnedValue::try_from(Value::from(value)).expect("text is always a D-Bus value");
            section.insert(key.to_owned(), value);
        }
        self.saved_connection(profile.path.clone())
            .await?
            .update(&settings)
            .await
            .map_err(refused)
    }

    async fn forget(&self, ssid: &str) -> Result<WifiState, DaemonError> {
        let saved: Vec<_> = self
            .saved()
            .await?
            .into_iter()
            .filter(|profile| profile.ssid == ssid)
            .collect();
        if saved.is_empty() {
            return Err(failure(
                "wifi_network_not_saved",
                format!("{ssid} is not a saved network."),
            ));
        }
        for profile in saved {
            match self.saved_connection(profile.path).await?.delete().await {
                Ok(()) => {}
                // Already deleted since it was listed.
                Err(error) if vanished(&error) => {}
                Err(error) => return Err(refused(error)),
            }
        }
        self.status().await
    }

    async fn manager(&self) -> Result<NetworkManagerProxy<'a>, DaemonError> {
        uncached(NetworkManagerProxy::builder(self.bus))
            .await
            .map_err(refused)
    }

    async fn device(
        &self,
        manager: &NetworkManagerProxy<'a>,
    ) -> Result<DeviceProxy<'a>, DaemonError> {
        for path in manager.get_devices().await.map_err(refused)? {
            let device = uncached(DeviceProxy::builder(self.bus).path(path).map_err(refused)?)
                .await
                .map_err(refused)?;
            match device.device_type().await {
                Ok(DEVICE_TYPE_WIFI) => return Ok(device),
                Ok(_) => {}
                // Unplugged since NetworkManager listed it.
                Err(error) if vanished(&error) => {}
                Err(error) => return Err(refused(error)),
            }
        }
        Err(failure(
            "wifi_absent",
            "This machine has no Wi-Fi adapter.".to_owned(),
        ))
    }

    async fn wireless(&self, device: &DeviceProxy<'a>) -> Result<WirelessProxy<'a>, DaemonError> {
        let path = device.inner().path().to_owned();
        uncached(
            WirelessProxy::builder(self.bus)
                .path(path)
                .map_err(refused)?,
        )
        .await
        .map_err(refused)
    }

    /// The named access points in range, each read in one call.
    /// The access point NetworkManager names as active when it is not among the listed ones;
    /// `None` for "/" (no access point named) or one that is gone.
    async fn unlisted_access_point(
        &self,
        active: OwnedObjectPath,
    ) -> Result<Option<InRange>, DaemonError> {
        if active.as_str() == "/" {
            return Ok(None);
        }
        self.access_point(active).await
    }

    /// The saved profile the device has up, through its active connection.
    async fn joined_profile<'s>(
        &self,
        device: &DeviceProxy<'a>,
        saved: &'s [Saved],
    ) -> Result<Option<&'s Saved>, DaemonError> {
        let active = device.active_connection().await.map_err(refused)?;
        if active.as_str() == "/" {
            return Ok(None);
        }
        let connection = match properties(self.bus, SERVICE, &active, ACTIVE_CONNECTION).await {
            Ok(connection) => connection,
            Err(error) if vanished(&error) => return Ok(None),
            Err(error) => return Err(refused(error)),
        };
        let Some(profile) = connection
            .get("Connection")
            .and_then(|profile| profile.downcast_ref::<ObjectPath<'_>>().ok())
            .map(OwnedObjectPath::from)
        else {
            return Ok(None);
        };
        Ok(saved.iter().find(|saved| saved.path == profile))
    }

    async fn in_range(&self, wireless: &WirelessProxy<'a>) -> Result<Vec<InRange>, DaemonError> {
        let mut found = Vec::new();
        for path in wireless.get_all_access_points().await.map_err(refused)? {
            if let Some(ap) = self.access_point(path).await? {
                found.push(ap);
            }
        }
        Ok(found)
    }

    /// One access point with a network name; `None` when it is out of range since NetworkManager
    /// named it, or hides its name.
    async fn access_point(&self, path: OwnedObjectPath) -> Result<Option<InRange>, DaemonError> {
        let ap = match properties(self.bus, SERVICE, &path, ACCESS_POINT).await {
            Ok(ap) => ap,
            Err(error) if vanished(&error) => return Ok(None),
            Err(error) => return Err(refused(error)),
        };
        let Some(ssid) = ap.get("Ssid").and_then(network_name) else {
            return Ok(None);
        };
        let flags = |name: &str| {
            ap.get(name)
                .and_then(|flags| flags.downcast_ref::<u32>().ok())
                .unwrap_or(0)
        };
        Ok(Some(InRange {
            key_management: KeyManagement::of(flags("Flags"), flags("WpaFlags"), flags("RsnFlags")),
            strength: ap
                .get("Strength")
                .and_then(|strength| strength.downcast_ref::<u8>().ok())
                .unwrap_or(0),
            hw_address: ap
                .get("HwAddress")
                .and_then(|hw| hw.downcast_ref::<&str>().ok())
                .map(|hw| hw.to_ascii_uppercase()),
            ssid,
            path,
        }))
    }

    async fn saved(&self) -> Result<Vec<Saved>, DaemonError> {
        let settings = uncached(SettingsProxy::builder(self.bus))
            .await
            .map_err(refused)?;
        let mut saved = Vec::new();
        for path in settings.list_connections().await.map_err(refused)? {
            match self
                .saved_connection(path.clone())
                .await?
                .get_settings()
                .await
            {
                Ok(settings) => saved.extend(Saved::read(path, settings)),
                // Deleted since NetworkManager listed it.
                Err(error) if vanished(&error) => {}
                Err(error) => return Err(refused(error)),
            }
        }
        Ok(saved)
    }

    async fn saved_connection(
        &self,
        path: OwnedObjectPath,
    ) -> Result<SavedConnectionProxy<'a>, DaemonError> {
        self.profile(path).await.map_err(refused)
    }

    async fn profile(&self, path: OwnedObjectPath) -> zbus::Result<SavedConnectionProxy<'a>> {
        uncached(SavedConnectionProxy::builder(self.bus).path(path)?).await
    }
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

fn not_in_range(ssid: &str) -> DaemonError {
    failure(
        "wifi_network_not_in_range",
        format!("No network named {ssid} is in range. Scan again or move closer."),
    )
}

/// NetworkManager's refusal in plain words: a permission refusal says how to grant it, and what
/// NetworkManager itself said goes to the log.
fn refused(error: zbus::Error) -> DaemonError {
    if timed_out(&error) {
        return failure(
            "wifi_unavailable",
            "NetworkManager did not answer in time. Try again.".to_owned(),
        );
    }
    match refusal_name(&error).as_deref() {
        Some(
            "org.freedesktop.NetworkManager.PermissionDenied"
            | "org.freedesktop.NetworkManager.Settings.PermissionDenied"
            | "org.freedesktop.DBus.Error.AccessDenied",
        ) => failure(
            "device_permission_denied",
            "This machine does not let Chariox change Wi-Fi. Allow the kernel's user to manage NetworkManager (polkit).".to_owned(),
        ),
        Some(name) if name.starts_with(SERVICE) => {
            log_warn(
                "NetworkManager refused a Wi-Fi request",
                serde_json::json!({"error": error_name(&error)}),
            );
            failure(
                "wifi_refused",
                "NetworkManager refused that; its reason is in the kernel's log. Try again."
                    .to_owned(),
            )
        }
        _ => {
            log_warn(
                "NetworkManager does not answer a Wi-Fi request",
                serde_json::json!({"error": error_name(&error)}),
            );
            failure(
                "wifi_unavailable",
                "NetworkManager does not answer. Check that it runs on this machine, then try again."
                    .to_owned(),
            )
        }
    }
}
