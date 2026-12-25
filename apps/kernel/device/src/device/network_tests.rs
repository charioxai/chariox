//! Wi-Fi against a NetworkManager stand-in served on a private D-Bus with NetworkManager's own
//! object paths, interfaces, property names, signals and errors, so every call goes over a real
//! bus and a join runs through the device states NetworkManager reports.
use super::test_bus::PrivateBus;
use super::*;
#[cfg(test)]
use crate::local::{WifiCommand, WifiNetwork, WifiSecurity, WifiState};
use std::collections::{HashMap, VecDeque};
#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/3";
const NEW_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/2";
const PRIVACY: u32 = 0x1;
const PSK: u32 = 0x100;
const EAP: u32 = 0x200;
const SAE: u32 = 0x400;
// NMDeviceState.
const PREPARE: u32 = 40;
const CONFIG: u32 = 50;
#[cfg(test)]
const NEED_AUTH: u32 = 60;
const ACTIVATED: u32 = 100;
#[cfg(test)]
const FAILED: u32 = 120;
#[cfg(test)]
const DISCONNECTED: u32 = 30;
// NMDeviceStateReason.
#[cfg(test)]
const NO_SECRETS: u32 = 7;
#[cfg(test)]
const SUPPLICANT_DISCONNECT: u32 = 8;
#[cfg(test)]
const DHCP_FAILED: u32 = 17;
#[cfg(test)]
const SSID_NOT_FOUND: u32 = 53;

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

fn settings_path(index: usize) -> OwnedObjectPath {
    path(&format!("/org/freedesktop/NetworkManager/Settings/{index}"))
}

fn ap_path(index: usize) -> OwnedObjectPath {
    path(&format!(
        "/org/freedesktop/NetworkManager/AccessPoint/{index}"
    ))
}

/// How the stand-in ends the joins it is asked for.
#[derive(Clone, Copy)]
enum Joins {
    Work,
    /// The network refuses the password and NetworkManager asks the phone shell for another.
    #[cfg(test)]
    AskForAnotherPassword,
    /// The network refuses the password and NetworkManager finds nobody to ask.
    #[cfg(test)]
    FindNobodyToAsk,
    /// Trailing teardown signals from a previous attempt arrive before this attempt enters CONFIG.
    #[cfg(test)]
    TrailingFailureThenWork,
    #[cfg(test)]
    Fail(u32),
    #[cfg(test)]
    NeverEnd,
}

impl Joins {
    /// The device states a join goes through after `PREPARE`, each with its reason.
    fn steps(self) -> Vec<(u32, u32)> {
        match self {
            Self::Work => vec![(CONFIG, 0), (ACTIVATED, 0)],
            #[cfg(test)]
            Self::AskForAnotherPassword => vec![(CONFIG, 0), (NEED_AUTH, SUPPLICANT_DISCONNECT)],
            #[cfg(test)]
            Self::FindNobodyToAsk => vec![
                (CONFIG, 0),
                (NEED_AUTH, 0),
                (FAILED, NO_SECRETS),
                (DISCONNECTED, 0),
            ],
            #[cfg(test)]
            Self::TrailingFailureThenWork => vec![
                (FAILED, NO_SECRETS),
                (DISCONNECTED, 0),
                (CONFIG, 0),
                (ACTIVATED, 0),
            ],
            #[cfg(test)]
            Self::Fail(reason) => vec![(CONFIG, 0), (FAILED, reason), (DISCONNECTED, 0)],
            #[cfg(test)]
            Self::NeverEnd => vec![(CONFIG, 0)],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Deny {
    /// polkit refuses the kernel's user on NetworkManager itself.
    #[cfg(test)]
    Manager,
    /// polkit refuses the kernel's user on the saved connections.
    Settings,
    /// The bus policy refuses the kernel's user.
    Bus,
    /// NetworkManager refuses for a reason of its own.
    #[cfg(test)]
    Internal,
}

/// What NetworkManager knows, shared by its objects, and what Chariox asked of it.
struct World {
    wifi_enabled: bool,
    device_state: u32,
    active_connection: OwnedObjectPath,
    active_ap: OwnedObjectPath,
    /// Path, name and strength of each access point, in the order NetworkManager lists them.
    access_points: Vec<(OwnedObjectPath, &'static str, u8)>,
    /// The saved connections in the order NetworkManager lists them.
    listed: Vec<OwnedObjectPath>,
    profiles: HashMap<String, SettingsMap>,
    joins: Joins,
    join_sequence: VecDeque<Joins>,
    deny: Option<Deny>,
    scan_just_ran: bool,
    hangs: bool,
    activated: Vec<(String, String, String)>,
    added: Vec<(SettingsMap, String, String)>,
    updated: Vec<(String, SettingsMap)>,
    deleted: Vec<String>,
    deactivated: Vec<String>,
    scans: usize,
    on_activate: Option<Arc<dyn Fn(usize) + Send + Sync>>,
}

impl World {
    fn strongest_ap(&self, ssid: &str) -> OwnedObjectPath {
        self.access_points
            .iter()
            .filter(|(_, name, _)| *name == ssid)
            .max_by_key(|(_, _, strength)| *strength)
            .map(|(path, _, _)| path.clone())
            .expect("the stand-in joins only networks in range")
    }

    fn ssid_of(&self, connection: &str) -> String {
        let ssid =
            Vec::<u8>::try_from(self.profiles[connection]["802-11-wireless"]["ssid"].clone())
                .unwrap();
        String::from_utf8(ssid).unwrap()
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    /// Starts a join as NetworkManager does: the access point is named at once, the device
    /// then goes through its states, and the connection is the device's only once activated.
    async fn start_join(&self, server: &zbus::ObjectServer, ap: OwnedObjectPath) {
        let device = server.interface::<_, Device>(WLAN).await.unwrap();
        let steps = {
            let mut world = self.get();
            world.device_state = PREPARE;
            world.active_ap = ap;
            let next = world.join_sequence.pop_front().unwrap_or(world.joins);
            next.steps()
        };
        let world = self.clone();
        tokio::spawn(async move {
            let mut old = PREPARE;
            for (state, reason) in steps {
                tokio::time::sleep(Duration::from_millis(20)).await;
                {
                    let mut world = world.get();
                    world.device_state = state;
                    if state == ACTIVATED {
                        world.active_connection = path(NEW_ACTIVE);
                    }
                }
                // The phone under test may be gone by now.
                let _ =
                    Device::device_state_changed(device.signal_emitter(), state, old, reason).await;
                old = state;
            }
        });
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager")]
enum NmError {
    #[zbus(error)]
    ZBus(zbus::Error),
    PermissionDenied(String),
    Failed(String),
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.Settings")]
enum SettingsError {
    #[zbus(error)]
    ZBus(zbus::Error),
    PermissionDenied(String),
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.Device")]
enum DeviceError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotAllowed(String),
}

struct Manager {
    devices: Vec<OwnedObjectPath>,
    world: Shared,
}

impl Manager {
    fn refuse_when_denied(&self) -> Result<(), NmError> {
        match self.world.get().deny {
            #[cfg(test)]
            Some(Deny::Manager) => Err(NmError::PermissionDenied(
                "Not authorized to control networking.".into(),
            )),
            #[cfg(test)]
            Some(Deny::Internal) => Err(NmError::Failed(
                "supplicant interface wlan0 in state 7".into(),
            )),
            _ => Ok(()),
        }
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    async fn get_devices(&self) -> Vec<OwnedObjectPath> {
        let hangs = self.world.get().hangs;
        if hangs {
            std::future::pending::<()>().await;
        }
        self.devices.clone()
    }

    async fn activate_connection(
        &self,
        connection: OwnedObjectPath,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> Result<OwnedObjectPath, NmError> {
        self.refuse_when_denied()?;
        let (ap, count, hook) = {
            let mut world = self.world.get();
            world.activated.push((
                connection.to_string(),
                device.to_string(),
                specific_object.to_string(),
            ));
            (
                world.strongest_ap(&world.ssid_of(connection.as_str())),
                world.activated.len(),
                world.on_activate.clone(),
            )
        };
        if let Some(hook) = hook {
            hook(count);
        }
        self.world.start_join(server, ap).await;
        Ok(path(NEW_ACTIVE))
    }

    /// Completes the profile from the access point and saves it, as NetworkManager does.
    async fn add_and_activate_connection(
        &self,
        connection: SettingsMap,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), NmError> {
        self.refuse_when_denied()?;
        let created = settings_path(9);
        {
            let mut world = self.world.get();
            let ssid = world
                .access_points
                .iter()
                .find(|(path, _, _)| *path == specific_object)
                .map(|(_, ssid, _)| *ssid)
                .expect("the stand-in joins only networks in range");
            let mut profile = wifi_profile(ssid, None, 0);
            profile.extend(connection.clone());
            world.profiles.insert(created.to_string(), profile);
            world.listed.push(created.clone());
            world
                .added
                .push((connection, device.to_string(), specific_object.to_string()));
        }
        self.world.start_join(server, specific_object).await;
        Ok((created, path(NEW_ACTIVE)))
    }

    fn deactivate_connection(&self, active_connection: OwnedObjectPath) {
        self.world
            .get()
            .deactivated
            .push(active_connection.to_string());
    }

    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.world.get().wifi_enabled
    }

    #[zbus(property)]
    fn set_wireless_enabled(&mut self, enabled: bool) -> zbus::fdo::Result<()> {
        let mut world = self.world.get();
        if world.deny == Some(Deny::Bus) {
            return Err(zbus::fdo::Error::AccessDenied(
                "Rejected send message, 2 matched rules".into(),
            ));
        }
        world.wifi_enabled = enabled;
        Ok(())
    }

    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> bool {
        true
    }
}

struct Device {
    kind: u32,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    // Named apart from the change notification zbus generates for the `State` property.
    #[zbus(signal, name = "StateChanged")]
    async fn device_state_changed(
        emitter: &SignalEmitter<'_>,
        new_state: u32,
        old_state: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(property)]
    fn device_type(&self) -> u32 {
        self.kind
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        self.world.get().device_state
    }

    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        self.world.get().active_connection.clone()
    }
}

struct Wireless(Shared);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        let world = self.0.get();
        world
            .access_points
            .iter()
            .map(|(path, _, _)| path.clone())
            .collect()
    }

    fn request_scan(&self, _options: HashMap<String, OwnedValue>) -> Result<(), DeviceError> {
        let mut world = self.0.get();
        if world.scan_just_ran {
            return Err(DeviceError::NotAllowed(
                "Scanning not allowed immediately following previous scan".into(),
            ));
        }
        world.scans += 1;
        Ok(())
    }

    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        self.0.get().active_ap.clone()
    }
}

struct ActiveConnection {
    connection: OwnedObjectPath,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl ActiveConnection {
    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        self.connection.clone()
    }
}

struct AccessPoint {
    ssid: &'static str,
    strength: u8,
    flags: u32,
    rsn_flags: u32,
    hw_address: String,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl AccessPoint {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        self.ssid.as_bytes().to_vec()
    }
    #[zbus(property)]
    fn strength(&self) -> u8 {
        self.strength
    }
    #[zbus(property)]
    fn flags(&self) -> u32 {
        self.flags
    }
    #[zbus(property)]
    fn wpa_flags(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn rsn_flags(&self) -> u32 {
        self.rsn_flags
    }
    #[zbus(property)]
    fn hw_address(&self) -> String {
        self.hw_address.clone()
    }
}

struct Settings(Shared);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Settings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        self.0.get().listed.clone()
    }
}

/// Serves whichever saved connection the world holds at its path.
struct SavedConnection {
    path: OwnedObjectPath,
    world: Shared,
}

impl SavedConnection {
    fn refuse_when_denied(&self) -> Result<(), SettingsError> {
        if self.world.get().deny == Some(Deny::Settings) {
            return Err(SettingsError::PermissionDenied(
                "Insufficient privileges".into(),
            ));
        }
        Ok(())
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl SavedConnection {
    fn get_settings(&self) -> SettingsMap {
        self.world.get().profiles[self.path.as_str()].clone()
    }

    fn update(&self, properties: SettingsMap) -> Result<(), SettingsError> {
        self.refuse_when_denied()?;
        let mut world = self.world.get();
        world
            .profiles
            .insert(self.path.to_string(), properties.clone());
        world.updated.push((self.path.to_string(), properties));
        Ok(())
    }

    fn delete(&self) -> Result<(), SettingsError> {
        self.refuse_when_denied()?;
        let mut world = self.world.get();
        world.listed.retain(|path| *path != self.path);
        world.deleted.push(self.path.to_string());
        Ok(())
    }
}

/// A saved Wi-Fi profile as `GetSettings` shows it: without its password.
fn wifi_profile(ssid: &str, mode: Option<&str>, last_used: u64) -> SettingsMap {
    let mut wifi = HashMap::from([(
        "ssid".to_owned(),
        owned(Value::from(ssid.as_bytes().to_vec())),
    )]);
    if let Some(mode) = mode {
        wifi.insert("mode".to_owned(), owned(Value::from(mode)));
    }
    HashMap::from([
        (
            "connection".to_owned(),
            HashMap::from([
                ("type".to_owned(), owned(Value::from("802-11-wireless"))),
                ("id".to_owned(), owned(Value::from(ssid))),
                ("timestamp".to_owned(), owned(Value::from(last_used))),
            ]),
        ),
        ("802-11-wireless".to_owned(), wifi),
    ])
}

fn ethernet_profile() -> SettingsMap {
    HashMap::from([(
        "connection".to_owned(),
        HashMap::from([("type".to_owned(), owned(Value::from("802-3-ethernet")))]),
    )])
}

struct Setup {
    extra_networks: Vec<&'static str>,
    wifi_adapter: bool,
    /// The phone is in the middle of joining the cafe's network.
    joining: bool,
    /// NetworkManager lists an access point and a saved connection that are gone when read.
    vanishing: bool,
    /// The phone roamed to another access point of its network that NetworkManager does not list
    /// among the scanned ones (row 1483).
    roamed: bool,
    /// After a roam NetworkManager keeps the device activated on the Home profile but names no
    /// access point ("/"), as on the phone on 2026-12-20 (row 1483).
    lost_access_point: bool,
    joins: Joins,
    deny: Option<Deny>,
    /// Shortens the wait a test is about.
    shorten: fn(&mut DeviceWaits),
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            extra_networks: vec![],
            wifi_adapter: true,
            joining: false,
            vanishing: false,
            roamed: false,
            lost_access_point: false,
            joins: Joins::Work,
            deny: None,
            shorten: |_| {},
        }
    }
}

/// A phone on its home network, which two access points carry. In range too: an open cafe, a
/// WPA3 neighbour, an office 802.1X network, a hidden network, and a network whose weaker access
/// point is open and whose stronger one takes a password. Saved: the home network twice, the
/// one used last listed last, and two hotspots the phone itself makes, named like the home and
/// cafe networks.
pub struct Phone {
    _temp: tempfile::TempDir,
    _bus: PrivateBus,
    _service: zbus::Connection,
    pub services: DeviceServices,
    world: Shared,
}

async fn phone(setup: Setup) -> Phone {
    let temp = tempfile::tempdir().unwrap();
    let bus = PrivateBus::start(temp.path(), "system");
    let service = bus.serve("org.freedesktop.NetworkManager").await;
    let server = service.object_server();
    let access_points = [
        ("Home", 70, PRIVACY, PSK),
        ("Home", 80, PRIVACY, PSK),
        ("Cafe", 90, 0, 0),
        ("Neighbour", 60, PRIVACY, SAE),
        ("Office", 40, PRIVACY, EAP),
        ("", 99, PRIVACY, PSK),
        ("Mixed", 50, 0, 0),
        ("Mixed", 75, PRIVACY, PSK),
    ];
    let mut listed_aps = Vec::new();
    for (index, (ssid, strength, flags, rsn_flags)) in access_points
        .into_iter()
        .chain(
            setup
                .extra_networks
                .into_iter()
                .map(|name| (name, 85, 0, 0)),
        )
        .enumerate()
    {
        let access_point = AccessPoint {
            ssid,
            strength,
            flags,
            rsn_flags,
            hw_address: format!("02:00:00:00:00:{index:02X}"),
        };
        server.at(ap_path(index), access_point).await.unwrap();
        listed_aps.push((ap_path(index), ssid, strength));
    }
    let profiles = [
        (1, ethernet_profile()),
        (4, wifi_profile("Home", Some("infrastructure"), 50)),
        (3, wifi_profile("Cafe", Some("ap"), 300)),
        (5, wifi_profile("Home", Some("ap"), 200)),
        (2, wifi_profile("Home", None, 100)),
    ];
    let mut listed: Vec<_> = profiles
        .iter()
        .map(|(index, _)| settings_path(*index))
        .collect();
    if setup.vanishing {
        listed_aps.insert(0, (ap_path(99), "Gone", 100));
        listed.insert(0, settings_path(99));
    }
    // NetworkManager serves the access point it roamed to, but lists only the scanned ones.
    let roamed_ap = ap_path(77);
    if setup.roamed {
        let access_point = AccessPoint {
            ssid: "Home",
            strength: 70,
            flags: PRIVACY,
            rsn_flags: PSK,
            hw_address: "02:00:00:00:00:77".to_owned(),
        };
        server.at(roamed_ap.clone(), access_point).await.unwrap();
    }
    let world = Shared(Arc::new(Mutex::new(World {
        wifi_enabled: true,
        device_state: if setup.joining { CONFIG } else { ACTIVATED },
        active_connection: path("/org/freedesktop/NetworkManager/ActiveConnection/1"),
        active_ap: if setup.roamed {
            roamed_ap
        } else if setup.lost_access_point {
            path("/")
        } else {
            ap_path(if setup.joining { 2 } else { 0 })
        },
        access_points: listed_aps,
        listed,
        profiles: profiles
            .into_iter()
            .map(|(index, profile)| (settings_path(index).to_string(), profile))
            .collect(),
        joins: setup.joins,
        join_sequence: VecDeque::new(),
        deny: setup.deny,
        scan_just_ran: false,
        hangs: false,
        activated: Vec::new(),
        added: Vec::new(),
        updated: Vec::new(),
        deleted: Vec::new(),
        deactivated: Vec::new(),
        scans: 0,
        on_activate: None,
    })));
    // The profile a first join creates is served from the start; it is listed once created.
    for index in [1, 2, 3, 4, 5, 9] {
        let saved = SavedConnection {
            path: settings_path(index),
            world: world.clone(),
        };
        server.at(settings_path(index), saved).await.unwrap();
    }
    // The active connection of the Wi-Fi device: the Home profile it was joined with.
    server
        .at(
            "/org/freedesktop/NetworkManager/ActiveConnection/1",
            ActiveConnection {
                connection: settings_path(4),
            },
        )
        .await
        .unwrap();
    let mut devices = vec![path("/org/freedesktop/NetworkManager/Devices/1")];
    let ethernet = Device {
        kind: 1,
        world: world.clone(),
    };
    server.at(devices[0].clone(), ethernet).await.unwrap();
    if setup.wifi_adapter {
        devices.push(path(WLAN));
        let wlan = Device {
            kind: 2,
            world: world.clone(),
        };
        server.at(WLAN, wlan).await.unwrap();
        server.at(WLAN, Wireless(world.clone())).await.unwrap();
    }
    server
        .at(
            "/org/freedesktop/NetworkManager/Settings",
            Settings(world.clone()),
        )
        .await
        .unwrap();
    let manager = Manager {
        devices,
        world: world.clone(),
    };
    server
        .at("/org/freedesktop/NetworkManager", manager)
        .await
        .unwrap();
    let mut environment = bus.environment(temp.path());
    (setup.shorten)(&mut environment.waits);
    Phone {
        _temp: temp,
        _bus: bus,
        _service: service,
        services: DeviceServices::new(environment),
        world,
    }
}

pub async fn wifi_phone() -> Phone {
    phone(Setup::default()).await
}

impl Phone {
    pub fn received_password(&self, value: &str) -> bool {
        self.world()
            .added
            .iter()
            .any(|(settings, _, _)| text(settings, "802-11-wireless-security", "psk") == value)
    }
    #[cfg(test)]
    async fn wifi(&self, command: WifiCommand) -> Result<WifiState, DaemonError> {
        match self.services.handle(DeviceCommand::Wifi(command)).await? {
            DeviceResult::Wifi { wifi } => Ok(wifi),
            other => panic!("expected the Wi-Fi state, got {other:?}"),
        }
    }

    #[cfg(test)]
    async fn join(&self, ssid: &str, password: Option<&str>) -> Result<WifiState, DaemonError> {
        let command = DeviceCommand::Wifi(WifiCommand::Connect {
            ssid: ssid.into(),
            password_ref: password.map(|_| "test-wifi".into()),
            selection_id: None,
            request_password: false,
        });
        let result = self
            .services
            .handle_with_wifi(command, |_, _| async {
                Ok(password.map(|value| zeroize::Zeroizing::new(value.to_owned())))
            })
            .await?;
        let DeviceResult::Wifi { wifi } = result else {
            panic!("expected Wi-Fi")
        };
        Ok(wifi)
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.get()
    }
}

#[cfg(test)]
fn network(
    ssid: &str,
    strength: u8,
    security: WifiSecurity,
    connected: bool,
    saved: bool,
) -> WifiNetwork {
    WifiNetwork {
        ssid: ssid.into(),
        strength,
        security,
        connected,
        saved,
    }
}

#[cfg(test)]
fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn text(settings: &SettingsMap, section: &str, key: &str) -> String {
    String::try_from(settings[section][key].clone()).unwrap()
}

#[cfg(test)]
#[test]
fn wifi_vault_join_rejects_plain_passwords_and_takes_only_a_handle() {
    let parse = |field: &str| {
        serde_json::from_value::<DeviceCommand>(serde_json::json!({
            "op":"wifi", "action":"connect", "ssid":"Neighbour", (field):"example"
        }))
    };
    assert!(parse("password").is_err());
    assert!(parse("password_ref").is_ok());
    for action in ["scan", "status"] {
        assert!(serde_json::from_value::<DeviceCommand>(serde_json::json!({
            "op":"wifi", "action":action, "password":"example"
        }))
        .is_err());
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_late_password_does_not_replace_a_changed_connection_or_profile() {
    for change in ["network gone", "owner switched", "profile moved"] {
        let phone = phone(Setup::default()).await;
        let ssid = if change == "profile moved" {
            "Home"
        } else {
            "Neighbour"
        };
        let request = DeviceCommand::Wifi(WifiCommand::Connect {
            ssid: ssid.into(),
            password_ref: None,
            selection_id: None,
            request_password: true,
        });
        let result = phone
            .services
            .handle_with_wifi(request, |_, _| async {
                let mut world = phone.world();
                match change {
                    "network gone" => world.access_points.retain(|(_, name, _)| *name != ssid),
                    "owner switched" => world.active_ap = ap_path(2),
                    _ => {
                        world.profiles.insert(
                            settings_path(2).to_string(),
                            wifi_profile("Other", None, 100),
                        );
                    }
                }
                Ok(Some(zeroize::Zeroizing::new("late-answer".into())))
            })
            .await;
        let (reason, _) = code(result.unwrap_err());
        assert_eq!(
            reason,
            if change == "network gone" {
                "wifi_network_not_in_range"
            } else {
                "wifi_network_changed"
            }
        );
        let world = phone.world();
        assert!(world.added.is_empty() && world.activated.is_empty() && world.updated.is_empty());
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_binary_profile_is_distinct_from_a_text_ssid() {
    let phone = phone(Setup {
        extra_networks: vec!["Lab\u{fffd}"],
        ..Setup::default()
    })
    .await;
    let mut profile = wifi_profile("Lab", None, 50);
    profile
        .get_mut("802-11-wireless")
        .unwrap()
        .insert("ssid".into(), owned(Value::from(b"Lab\xff".to_vec())));
    phone
        .world()
        .profiles
        .insert(settings_path(4).to_string(), profile);
    let status = phone.wifi(WifiCommand::Status {}).await.unwrap();
    let lab = status
        .networks
        .iter()
        .find(|network| network.ssid == "Lab\u{fffd}")
        .unwrap();
    assert!(!lab.saved);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_vault_join_restores_the_previous_network_on_wrong_password() {
    let phone = phone(Setup {
        joins: Joins::AskForAnotherPassword,
        ..Setup::default()
    })
    .await;
    let (reason, message) = code(phone.join("Neighbour", Some("wrong")).await.unwrap_err());
    assert_eq!(reason, "wifi_password_wrong");
    assert_eq!(
        phone.world().activated.first().map(|args| args.0.clone()),
        Some(settings_path(2).to_string())
    );
    assert_eq!(message, "Wrong password for Neighbour. Try again.");
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lists_each_network_once_joined_first_then_by_signal() {
    let phone = phone(Setup::default()).await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

    assert_eq!(
        wifi,
        WifiState {
            enabled: true,
            radio_available: true,
            networks: vec![
                network("Home", 80, WifiSecurity::Password, true, true),
                network("Cafe", 90, WifiSecurity::Open, false, false),
                network("Mixed", 75, WifiSecurity::Password, false, false),
                network("Neighbour", 60, WifiSecurity::Password, false, false),
                network("Office", 40, WifiSecurity::Enterprise, false, false),
            ],
        }
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_stays_joined_after_a_roam_to_an_access_point_network_manager_does_not_list() {
    let phone = phone(Setup {
        roamed: true,
        ..Setup::default()
    })
    .await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

    assert_eq!(
        wifi.networks[0],
        network("Home", 80, WifiSecurity::Password, true, true),
        "the phone is still on Home after roaming between its access points"
    );
    assert_eq!(
        wifi.networks
            .iter()
            .filter(|network| network.connected)
            .count(),
        1
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_stays_joined_when_network_manager_names_no_access_point_after_a_roam() {
    let phone = phone(Setup {
        lost_access_point: true,
        ..Setup::default()
    })
    .await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

    assert_eq!(
        wifi.networks[0],
        network("Home", 80, WifiSecurity::Password, true, true),
        "the device is activated on the Home profile, so Home is joined"
    );
    assert_eq!(
        wifi.networks
            .iter()
            .filter(|network| network.connected)
            .count(),
        1
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_on_several_access_points_has_the_security_of_the_strongest() {
    let phone = phone(Setup::default()).await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();
    let (password_code, _) = code(phone.join("Mixed", None).await.unwrap_err());

    let mixed = wifi.networks.iter().find(|network| network.ssid == "Mixed");
    assert_eq!(
        mixed,
        Some(&network("Mixed", 75, WifiSecurity::Password, false, false)),
        "the weaker access point listed first is open"
    );
    // A join uses the same access point, so it asks for what status showed.
    assert_eq!(password_code, "wifi_password_required");
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_still_being_joined_is_not_shown_as_joined() {
    let phone = phone(Setup {
        joining: true,
        ..Setup::default()
    })
    .await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

    assert_eq!(
        wifi.networks[0],
        network("Cafe", 90, WifiSecurity::Open, false, false),
        "NetworkManager names the cafe's access point before the phone is on its network"
    );
    assert!(wifi.networks.iter().all(|network| !network.connected));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_skips_what_vanishes_while_it_is_read() {
    let phone = phone(Setup {
        vanishing: true,
        ..Setup::default()
    })
    .await;

    let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

    let names: Vec<_> = wifi.networks.iter().map(|n| n.ssid.as_str()).collect();
    assert_eq!(names, ["Home", "Cafe", "Mixed", "Neighbour", "Office"]);
    assert!(wifi.networks[0].saved);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_a_new_wpa3_network_sends_its_password_to_network_manager_only() {
    let phone = phone(Setup::default()).await;

    let wifi = phone
        .join("Neighbour", Some("correct horse battery"))
        .await
        .unwrap();

    {
        let world = phone.world();
        let (settings, device, access_point) = &world.added[0];
        assert_eq!(device, WLAN);
        assert_eq!(*access_point, ap_path(3).to_string());
        assert_eq!(
            text(settings, "802-11-wireless-security", "key-mgmt"),
            "sae"
        );
        assert_eq!(
            text(settings, "802-11-wireless-security", "psk"),
            "correct horse battery"
        );
    }
    let reply = serde_json::to_string(&DeviceResult::Wifi { wifi }).unwrap();
    assert!(!reply.contains("correct horse"), "{reply}");
    let request = DeviceCommand::Wifi(WifiCommand::Connect {
        ssid: "Neighbour".into(),
        password_ref: Some("home-wifi".into()),
        selection_id: None,
        request_password: false,
    });
    assert!(!format!("{request:?}").contains("correct horse"));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_answers_once_the_phone_is_on_the_network() {
    let phone = phone(Setup::default()).await;

    let wifi = phone
        .join("Neighbour", Some("correct horse battery"))
        .await
        .unwrap();

    // The stand-in activates the device a moment after it answered the join request.
    assert_eq!(
        wifi.networks[0],
        network("Neighbour", 60, WifiSecurity::Password, true, true)
    );
    assert!(phone.world().deleted.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_by_name_uses_the_scanned_case_for_new_and_saved_networks() {
    let phone = phone(Setup {
        extra_networks: vec!["iPhone"],
        ..Setup::default()
    })
    .await;
    let wifi = phone.join("Iphone", None).await.unwrap();
    assert_eq!(
        wifi.networks[0],
        network("iPhone", 85, WifiSecurity::Open, true, true)
    );
    let wifi = phone.join("home", None).await.unwrap();
    assert_eq!(
        wifi.networks[0],
        network("Home", 80, WifiSecurity::Password, true, true)
    );
    let world = phone.world();
    assert_eq!(world.added.len(), 1);
    assert_eq!(world.activated[0].0, settings_path(2).to_string());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_by_name_refuses_case_collisions_even_with_a_saved_match() {
    let phone = phone(Setup {
        extra_networks: vec!["HOME", "home"],
        ..Setup::default()
    })
    .await;
    let (reason, message) = code(phone.join("Home", None).await.unwrap_err());
    assert_eq!(reason, "wifi_network_ambiguous");
    assert!(message.contains("HOME, Home, home"), "{message}");
    let world = phone.world();
    assert!(world.added.is_empty() && world.activated.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_panel_selection_is_exact_even_when_a_similar_network_remains() {
    let phone = phone(Setup {
        extra_networks: vec!["HOME", "home"],
        ..Setup::default()
    })
    .await;
    let select = |ssid: &str| WifiCommand::Connect {
        ssid: ssid.into(),
        selection_id: Some(uuid::Uuid::new_v4()),
        password_ref: None,
        request_password: false,
    };
    let (reason, _) = code(phone.wifi(select("HoMe")).await.unwrap_err());
    assert_eq!(reason, "wifi_network_not_in_range");
    assert!(phone.world().activated.is_empty());
    let state = phone.wifi(select("Home")).await.unwrap();
    assert_eq!(state.networks[0].ssid, "Home");
    assert!(state.networks[0].connected);
    assert_eq!(phone.world().activated.len(), 1);
    assert!(phone.world().added.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_by_name_suggests_the_closest_network_without_joining_it() {
    let phone = phone(Setup::default()).await;
    let (reason, message) = code(phone.join("neigbour", None).await.unwrap_err());
    assert_eq!(reason, "wifi_network_not_in_range");
    assert!(
        message.contains("Neighbour") && message.contains("Scan again"),
        "{message}"
    );
    let world = phone.world();
    assert!(world.added.is_empty() && world.activated.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_an_open_network_needs_no_password() {
    let phone = phone(Setup::default()).await;

    phone.join("Cafe", None).await.unwrap();

    let world = phone.world();
    let (settings, _, access_point) = &world.added[0];
    assert!(
        settings.is_empty(),
        "an open network has no security settings"
    );
    assert_eq!(*access_point, ap_path(2).to_string());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_for_an_open_network_is_refused() {
    let phone = phone(Setup::default()).await;

    let refusal = code(phone.join("Cafe", Some("guess")).await.unwrap_err());

    assert_eq!(
        refusal,
        (
            "wifi_password_not_needed".to_owned(),
            "Cafe is an open network and takes no password. Join it without one.".to_owned()
        )
    );
    assert!(phone.world().added.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_a_saved_network_uses_the_settings_it_was_last_joined_with() {
    let phone = phone(Setup::default()).await;

    phone.join("Home", None).await.unwrap();

    let world = phone.world();
    assert_eq!(
        world.activated,
        vec![(
            settings_path(2).to_string(),
            WLAN.to_owned(),
            "/".to_owned()
        )],
        "the older profile and the hotspot of the same name are listed first"
    );
    assert!(world.added.is_empty() && world.updated.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_password_for_a_saved_network_replaces_the_saved_one() {
    let phone = phone(Setup::default()).await;

    phone.join("Home", Some("new router key")).await.unwrap();

    let world = phone.world();
    assert_eq!(world.updated.len(), 1);
    let (updated, settings) = &world.updated[0];
    assert_eq!(*updated, settings_path(2).to_string());
    assert_eq!(
        text(settings, "802-11-wireless-security", "psk"),
        "new router key"
    );
    assert_eq!(
        text(settings, "802-11-wireless-security", "key-mgmt"),
        "wpa-psk"
    );
    assert_eq!(
        text(settings, "connection", "id"),
        "Home",
        "the rest of the profile stays"
    );
    assert_eq!(world.activated[0].0, settings_path(2).to_string());
    assert!(world.added.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_on_a_first_join_says_so_and_saves_nothing() {
    for joins in [Joins::AskForAnotherPassword, Joins::FindNobodyToAsk] {
        let phone = phone(Setup {
            joins,
            ..Setup::default()
        })
        .await;

        let refusal = code(phone.join("Neighbour", Some("wrong")).await.unwrap_err());
        let wifi = phone.wifi(WifiCommand::Status {}).await.unwrap();

        assert_eq!(
            refusal,
            (
                "wifi_password_wrong".to_owned(),
                "Wrong password for Neighbour. Try again.".to_owned()
            )
        );
        assert_eq!(phone.world().deleted, vec![settings_path(9).to_string()]);
        let neighbour = wifi.networks.iter().find(|n| n.ssid == "Neighbour");
        assert_eq!(
            neighbour,
            Some(&network(
                "Neighbour",
                60,
                WifiSecurity::Password,
                false,
                false
            ))
        );
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_for_a_saved_network_ends_the_attempt_and_keeps_the_network() {
    let phone = phone(Setup {
        joins: Joins::AskForAnotherPassword,
        ..Setup::default()
    })
    .await;

    let (wrong, _) = code(phone.join("Home", Some("old key")).await.unwrap_err());

    assert_eq!(wrong, "wifi_password_wrong");
    let world = phone.world();
    assert_eq!(world.deactivated, vec![NEW_ACTIVE.to_owned()]);
    assert!(world.deleted.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_that_fails_says_what_to_do_and_saves_nothing() {
    for (reason, expected) in [
        (
            DHCP_FAILED,
            (
                "wifi_join_failed",
                "The phone could not join Cafe. Move closer and try again.",
            ),
        ),
        (
            SSID_NOT_FOUND,
            (
                "wifi_network_not_in_range",
                "No network named Cafe is in range. Scan again or move closer.",
            ),
        ),
    ] {
        let phone = phone(Setup {
            joins: Joins::Fail(reason),
            ..Setup::default()
        })
        .await;

        let (code, message) = code(phone.join("Cafe", None).await.unwrap_err());

        assert_eq!((code.as_str(), message.as_str()), expected);
        assert_eq!(phone.world().deleted, vec![settings_path(9).to_string()]);
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_the_network_never_answers_ends_in_time_and_saves_nothing() {
    let phone = phone(Setup {
        joins: Joins::NeverEnd,
        shorten: |waits| waits.wifi_join = Duration::from_millis(300),
        ..Setup::default()
    })
    .await;

    let refusal = code(phone.join("Cafe", None).await.unwrap_err());

    assert_eq!(
        refusal,
        (
            "wifi_join_timeout".to_owned(),
            "Cafe did not let the phone join in time. Move closer and try again.".to_owned()
        )
    );
    assert_eq!(phone.world().deleted, vec![settings_path(9).to_string()]);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joins_that_cannot_work_say_why_and_change_nothing() {
    let phone = phone(Setup::default()).await;

    let (code_1, message_1) = code(phone.join("Neighbour", None).await.unwrap_err());
    let (code_2, message_2) = code(phone.join("Office", None).await.unwrap_err());
    let (code_3, message_3) = code(phone.join("Airport", None).await.unwrap_err());
    let (code_4, _) = code(phone.join("Airport", Some("guess")).await.unwrap_err());

    assert_eq!(code_1, "wifi_password_required");
    assert_eq!(message_1, "Neighbour needs its password.");
    assert_eq!(code_2, "wifi_security_unsupported");
    assert!(
        message_2.contains("phone's own Wi-Fi settings"),
        "{message_2}"
    );
    assert_eq!(code_3, "wifi_network_not_in_range");
    assert!(message_3.starts_with("No network named Airport is in range."));
    assert!(message_3.contains("Scan again"));
    assert_eq!(code_4, "wifi_network_not_in_range");
    let world = phone.world();
    assert!(world.added.is_empty() && world.activated.is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgetting_deletes_the_saved_networks_of_that_name_and_no_hotspot() {
    let phone = phone(Setup::default()).await;

    let wifi = phone
        .wifi(WifiCommand::Forget {
            ssid: "Home".into(),
        })
        .await
        .unwrap();
    let log = crate::logging::capture::start();
    // The cafe's name is saved only as a hotspot the phone itself makes.
    let not_saved = code(
        phone
            .wifi(WifiCommand::Forget {
                ssid: "Cafe".into(),
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        phone.world().deleted,
        vec![settings_path(4).to_string(), settings_path(2).to_string()]
    );
    assert!(!wifi.networks[0].saved);
    assert!(logged(
        &log,
        "Device request refused",
        "wifi_network_not_saved"
    ));
    assert!(!log
        .records()
        .iter()
        .any(|record| record.starts_with("daemon.device ") && record.contains("Cafe")));
    assert_eq!(
        not_saved,
        (
            "wifi_network_not_saved".to_owned(),
            "Cafe is not a saved network.".to_owned()
        )
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_switch_and_scan_reach_network_manager() {
    let phone = phone(Setup::default()).await;

    phone.wifi(WifiCommand::Scan {}).await.unwrap();
    let wifi = phone
        .wifi(WifiCommand::SetEnabled { enabled: false })
        .await
        .unwrap();

    assert!(!wifi.enabled);
    assert_eq!(phone.world().scans, 1);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_right_after_another_shows_what_that_one_found() {
    let phone = phone(Setup::default()).await;
    phone.world().scan_just_ran = true;

    let wifi = phone.wifi(WifiCommand::Scan {}).await.unwrap();

    assert_eq!(wifi.networks.len(), 5);
    assert_eq!(phone.world().scans, 0);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_with_wifi_off_says_to_turn_it_on() {
    let phone = phone(Setup::default()).await;
    phone.world().wifi_enabled = false;

    let refusal = code(phone.wifi(WifiCommand::Scan {}).await.unwrap_err());

    assert_eq!(
        refusal,
        (
            "wifi_off".to_owned(),
            "Wi-Fi is off. Turn it on, then scan.".to_owned()
        )
    );
    assert_eq!(phone.world().scans, 0);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_permission_says_what_to_do() {
    let forget_home = WifiCommand::Forget {
        ssid: "Home".into(),
    };
    let join_cafe = WifiCommand::Connect {
        ssid: "Cafe".into(),
        password_ref: None,
        selection_id: None,
        request_password: false,
    };
    for (deny, command) in [
        (Deny::Manager, join_cafe),
        (Deny::Settings, forget_home),
        (Deny::Bus, WifiCommand::SetEnabled { enabled: false }),
    ] {
        let log = crate::logging::capture::start();
        let phone = phone(Setup {
            deny: Some(deny),
            ..Setup::default()
        })
        .await;

        let refusal = code(phone.wifi(command).await.unwrap_err());

        assert_eq!(
            refusal,
            (
                "device_permission_denied".to_owned(),
                "This machine does not let Chariox change Wi-Fi. Use the machine's own settings, or ask whoever set it up to allow this for Chariox.".to_owned()
            )
        );
        assert!(
            logged(
                &log,
                "the service does not give Chariox the right to change it",
                "NetworkManager"
            ),
            "{:?}",
            log.records()
        );
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_logs_only_the_dbus_name_and_never_a_password() {
    let log = crate::logging::capture::start();
    let phone = phone(Setup {
        deny: Some(Deny::Internal),
        ..Setup::default()
    })
    .await;

    let refusal = code(phone.join("Cafe", None).await.unwrap_err());
    let with_password = phone
        .join("Neighbour", Some("never-logged-wifi-password"))
        .await;

    assert_eq!(
        refusal,
        (
            "wifi_refused".to_owned(),
            "The Wi-Fi service of this machine refused it. Try again.".to_owned()
        )
    );
    assert!(
        logged(
            &log,
            "NetworkManager refused a Wi-Fi request",
            "org.freedesktop.NetworkManager"
        ),
        "{:?}",
        log.records()
    );
    assert!(with_password.is_err());
    assert!(!log
        .records()
        .iter()
        .any(|record| record.contains("never-logged-wifi-password")));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_manager_that_never_answers_ends_the_request() {
    let phone = phone(Setup {
        shorten: |waits| waits.call = Duration::from_millis(300),
        ..Setup::default()
    })
    .await;
    phone.world().hangs = true;

    let refusal = code(phone.wifi(WifiCommand::Status {}).await.unwrap_err());

    assert_eq!(
        refusal,
        (
            "wifi_unavailable".to_owned(),
            "The Wi-Fi service of this machine did not answer in time. Try again.".to_owned()
        )
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_wifi_says_so() {
    let phone = phone(Setup {
        wifi_adapter: false,
        ..Setup::default()
    })
    .await;

    let (code, message) = code(phone.wifi(WifiCommand::Status {}).await.unwrap_err());

    assert_eq!(
        (code.as_str(), message.as_str()),
        ("wifi_absent", "This machine has no Wi-Fi adapter.")
    );
}

#[test]
fn parse_kernel_self_disconnect_recognizes_corrupt_beacon_and_mode_change() {
    let lines = [
        "wlan0: authenticate with aa:bb:cc:dd:ee:ff (local address=02:00:00:00:01:00)",
        "wlan0: associating to AP aa:bb:cc:dd:ee:ff with corrupt beacon",
        "wlan0: associate with aa:bb:cc:dd:ee:ff (try 1/3)",
        "wlan0: RX ReassocResp from aa:bb:cc:dd:ee:ff (capab=0x511 status=0 aid=4)",
        "wlan0: associated",
        "wlan0: VHT information is missing, disabling VHT",
        "wlan0: AP appears to change mode (expected VHT, found HT), disconnect",
    ];
    assert_eq!(
        super::network::parse_kernel_self_disconnect(&lines),
        Some(Some("AA:BB:CC:DD:EE:FF".to_owned()))
    );
    assert_eq!(
        super::network::parse_kernel_self_disconnect(&[
            "wlan0: authenticate with aa:bb:cc:dd:ee:ff",
            "wlan0: associated",
        ]),
        None
    );
    // Disabling VHT alone is not a disconnect and must not hide a wrong password.
    assert_eq!(
        super::network::parse_kernel_self_disconnect(&[
            "wlan0: authenticate with aa:bb:cc:dd:ee:ff",
            "wlan0: associated",
            "wlan0: VHT information is missing, disabling VHT",
        ]),
        None
    );
}

#[cfg(test)]
async fn timed_bus(phone: &Phone) -> zbus::Connection {
    zbus::connection::Builder::address(phone._bus.address.as_str())
        .unwrap()
        .method_timeout(Duration::from_secs(10))
        .build()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kernel_self_disconnect_tries_other_ap_first_and_never_says_wrong_password() {
    let phone = phone(Setup::default()).await;
    phone.world().join_sequence = VecDeque::from([Joins::FindNobodyToAsk, Joins::Work]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_hook = calls.clone();
    let hook = Arc::new(move || {
        if calls_hook.fetch_add(1, Ordering::SeqCst) == 0 {
            Some(Some("02:00:00:00:00:00".to_owned()))
        } else {
            None
        }
    });
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(PathBuf::from("/nonexistent/link-health.json"), Some(hook));
    let state = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .expect("should recover on the other AP without asking for a password");
    assert!(state
        .networks
        .iter()
        .any(|n| n.ssid == "Home" && n.connected));
    let world = phone.world();
    assert_eq!(world.activated.len(), 2);
    assert_eq!(world.activated[0].2, "/");
    assert_eq!(world.activated[1].2, ap_path(1).to_string());
    assert!(world.updated.is_empty());
    assert!(world.deleted.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kernel_self_disconnect_on_every_ap_returns_join_failed_never_wrong_password() {
    let phone = phone(Setup {
        joins: Joins::FindNobodyToAsk,
        ..Setup::default()
    })
    .await;
    let hook = Arc::new(|| Some(Some("02:00:00:00:00:00".to_owned())));
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(PathBuf::from("/nonexistent/link-health.json"), Some(hook));
    let err = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    let (reason, message) = code(err);
    assert_eq!(reason, "wifi_join_failed");
    assert!(
        !message.to_lowercase().contains("wrong password"),
        "{message}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_network_changed_router_key_retries_three_times_then_asks_and_honors_health_flag() {
    let phone = phone(Setup {
        joins: Joins::FindNobodyToAsk,
        ..Setup::default()
    })
    .await;
    let no_self_disc = Arc::new(|| None);
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2)).with_test_hooks(
        PathBuf::from("/nonexistent/link-health.json"),
        Some(no_self_disc.clone()),
    );
    let err = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    let (reason, message) = code(err);
    assert_eq!(reason, "wifi_password_wrong");
    assert_eq!(message, "Wrong password for Home. Try again.");
    assert_eq!(phone.world().activated.len(), 3);

    // If link-watch already hit 3 non-self failures (wifi_auth_ask: true), ask right away.
    let health_file = phone._temp.path().join("link-health.json");
    std::fs::write(&health_file, r#"{"wifi_auth_ask": true}"#).unwrap();
    phone.world().activated.clear();
    let wifi2 = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(health_file, Some(no_self_disc));
    let err2 = wifi2
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    assert_eq!(code(err2).0, "wifi_password_wrong");
    assert_eq!(phone.world().activated.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn never_used_saved_network_with_wrong_key_asks_immediately() {
    let phone = phone(Setup {
        joins: Joins::FindNobodyToAsk,
        ..Setup::default()
    })
    .await;
    // Mark Home profiles as never used (timestamp = 0).
    {
        let mut world = phone.world();
        for profile in world.profiles.values_mut() {
            if let Some(conn) = profile.get_mut("connection") {
                conn.insert("timestamp".to_owned(), owned(Value::from(0u64)));
            }
        }
    }
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2)).with_test_hooks(
        PathBuf::from("/nonexistent/link-health.json"),
        Some(Arc::new(|| None)),
    );
    let err = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    assert_eq!(code(err).0, "wifi_password_wrong");
    assert_eq!(phone.world().activated.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_kmsg_falls_back_to_link_health_self_disconnect_without_reusing_it() {
    let phone = phone(Setup::default()).await;
    phone.world().join_sequence = VecDeque::from([Joins::FindNobodyToAsk, Joins::Work]);
    let health_file = phone._temp.path().join("link-health.json");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    std::fs::write(
        &health_file,
        serde_json::json!({
            "wifi_self_disconnect_at_ms": now_ms + 5_000,
            "wifi_self_disconnect_bssid": "02:00:00:00:00:00",
        })
        .to_string(),
    )
    .unwrap();
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_kmsg_path(phone._temp.path().join("no-kmsg"))
        .with_test_hooks(health_file.clone(), None);
    let state = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .expect("link-health.json self-disconnect fallback should recover on the other AP");
    assert!(state
        .networks
        .iter()
        .any(|n| n.ssid == "Home" && n.connected));
    assert_eq!(phone.world().activated.len(), 2);
    assert_eq!(phone.world().activated[1].2, ap_path(1).to_string());

    // The same timestamp must not be consumed a second time when later retries fail with a real wrong key.
    phone.world().activated.clear();
    phone.world().join_sequence = VecDeque::from([
        Joins::FindNobodyToAsk,
        Joins::FindNobodyToAsk,
        Joins::FindNobodyToAsk,
        Joins::FindNobodyToAsk,
    ]);
    let wifi2 = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_kmsg_path(phone._temp.path().join("no-kmsg"))
        .with_test_hooks(health_file, None);
    let err = wifi2
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    assert_eq!(code(err).0, "wifi_password_wrong");
    // 1 self-disconnect retry + 3 non-self failures (first non-self is retry #1).
    assert_eq!(phone.world().activated.len(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trailing_failed_signal_from_first_attempt_does_not_abort_retry_attempt() {
    let phone = phone(Setup::default()).await;
    phone.world().join_sequence =
        VecDeque::from([Joins::AskForAnotherPassword, Joins::TrailingFailureThenWork]);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_hook = calls.clone();
    let hook = Arc::new(move || {
        if calls_hook.fetch_add(1, Ordering::SeqCst) == 0 {
            Some(Some("02:00:00:00:00:00".to_owned()))
        } else {
            None
        }
    });
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(PathBuf::from("/nonexistent/link-health.json"), Some(hook));
    let state = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .expect("trailing no-secrets from attempt 1 must not abort attempt 2");
    assert!(state
        .networks
        .iter()
        .any(|n| n.ssid == "Home" && n.connected));
    assert_eq!(phone.world().activated.len(), 2);
    assert_eq!(phone.world().activated[1].2, ap_path(1).to_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_health_auth_ask_scoped_to_another_network_does_not_suppress_retries() {
    let phone = phone(Setup {
        joins: Joins::FindNobodyToAsk,
        ..Setup::default()
    })
    .await;
    let health_file = phone._temp.path().join("link-health.json");
    std::fs::write(
        &health_file,
        r#"{"wifi_auth_ask": true, "wifi_auth_ask_connection": "OtherNet"}"#,
    )
    .unwrap();
    let no_self_disc = Arc::new(|| None);
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(health_file.clone(), Some(no_self_disc.clone()));
    let err = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    assert_eq!(code(err).0, "wifi_password_wrong");
    assert_eq!(phone.world().activated.len(), 3);
    // Attempt 1 used "/" (strongest AP = ap_path(1)); attempt 2 should prefer the other AP (ap_path(0)).
    assert_eq!(phone.world().activated[1].2, ap_path(0).to_string());

    std::fs::write(
        &health_file,
        r#"{"wifi_auth_ask": true, "wifi_auth_ask_connection": "Home"}"#,
    )
    .unwrap();
    phone.world().activated.clear();
    let wifi2 = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_test_hooks(health_file, Some(no_self_disc));
    let err2 = wifi2
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: None,
                request_password: false,
            },
            |_, _| async { Ok(None) },
        )
        .await
        .unwrap_err();
    assert_eq!(code(err2).0, "wifi_password_wrong");
    assert_eq!(phone.world().activated.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readable_kmsg_does_not_double_consume_link_health_and_reports_wrong_password_on_try_2() {
    let phone = phone(Setup::default()).await;
    phone.world().join_sequence = VecDeque::from([Joins::FindNobodyToAsk, Joins::FindNobodyToAsk]);
    let kmsg_file = phone._temp.path().join("kmsg");
    std::fs::write(&kmsg_file, b"").unwrap();
    let health_file = phone._temp.path().join("link-health.json");
    let kmsg_writer = kmsg_file.clone();
    let health_writer = health_file.clone();
    phone.world().on_activate = Some(Arc::new(move |attempt| {
        if attempt == 1 {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&kmsg_writer)
                .unwrap();
            writeln!(
                f,
                "6,1,1000,-;wlan0: associating to AP 02:00:00:00:00:00 AP appears to change mode (expected VHT, found HT), disconnect"
            )
            .unwrap();
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            std::fs::write(
                &health_writer,
                serde_json::json!({
                    "wifi_self_disconnect_at_ms": now_ms + 5_000,
                    "wifi_self_disconnect_bssid": "02:00:00:00:00:00",
                })
                .to_string(),
            )
            .unwrap();
        }
    }));
    let bus = timed_bus(&phone).await;
    let wifi = super::network::Wifi::new(&bus, Duration::from_secs(2))
        .with_kmsg_path(kmsg_file)
        .with_test_hooks(health_file, None);
    let err = wifi
        .run(
            WifiCommand::Connect {
                ssid: "Home".into(),
                selection_id: None,
                password_ref: Some("test-wifi".into()),
                request_password: false,
            },
            |_, _| async { Ok(Some(zeroize::Zeroizing::new("wrong-password".into()))) },
        )
        .await
        .unwrap_err();
    let (reason, message) = code(err);
    assert_eq!(
        reason, "wifi_password_wrong",
        "attempt 2 wrong password must not be masked by attempt 1 link-health.json self-disconnect (got {message})"
    );
    assert_eq!(phone.world().activated.len(), 2);
    assert_eq!(phone.world().activated[1].2, ap_path(1).to_string());
}
