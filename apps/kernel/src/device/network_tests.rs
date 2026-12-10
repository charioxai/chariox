//! Wi-Fi against a NetworkManager stand-in served on a private D-Bus with NetworkManager's own
//! object paths, interfaces and property names, so every call goes over a real bus.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{WifiCommand, WifiNetwork, WifiPassword, WifiSecurity, WifiState};
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

#[derive(Default)]
struct Calls {
    activated: Vec<(String, String, String)>,
    added: Vec<(SettingsMap, String, String)>,
    deleted: Vec<String>,
    scans: usize,
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Calls>>);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager")]
enum NmError {
    #[zbus(error)]
    ZBus(zbus::Error),
    PermissionDenied(String),
}

struct Manager {
    devices: Vec<OwnedObjectPath>,
    enabled: bool,
    deny: bool,
    calls: Recorder,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        self.devices.clone()
    }

    fn activate_connection(
        &self,
        connection: OwnedObjectPath,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
    ) -> Result<OwnedObjectPath, NmError> {
        self.refuse_when_denied()?;
        self.calls.0.lock().unwrap().activated.push((
            connection.to_string(),
            device.to_string(),
            specific_object.to_string(),
        ));
        Ok(path("/org/freedesktop/NetworkManager/ActiveConnection/1"))
    }

    fn add_and_activate_connection(
        &self,
        connection: SettingsMap,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), NmError> {
        self.refuse_when_denied()?;
        self.calls.0.lock().unwrap().added.push((
            connection,
            device.to_string(),
            specific_object.to_string(),
        ));
        Ok((
            path("/org/freedesktop/NetworkManager/Settings/9"),
            path("/org/freedesktop/NetworkManager/ActiveConnection/2"),
        ))
    }

    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.enabled
    }

    #[zbus(property)]
    fn set_wireless_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> bool {
        true
    }
}

impl Manager {
    fn refuse_when_denied(&self) -> Result<(), NmError> {
        if self.deny {
            return Err(NmError::PermissionDenied(
                "Not authorized to control networking.".into(),
            ));
        }
        Ok(())
    }
}

struct Device {
    kind: u32,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        self.kind
    }
}

struct Wireless {
    access_points: Vec<OwnedObjectPath>,
    active: OwnedObjectPath,
    calls: Recorder,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        self.access_points.clone()
    }

    fn request_scan(&self, _options: HashMap<String, OwnedValue>) {
        self.calls.0.lock().unwrap().scans += 1;
    }

    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        self.active.clone()
    }
}

struct AccessPoint {
    ssid: &'static str,
    strength: u8,
    flags: u32,
    rsn_flags: u32,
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
}

struct Settings {
    saved: Arc<Mutex<Vec<OwnedObjectPath>>>,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Settings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        self.saved.lock().unwrap().clone()
    }
}

struct SavedConnection {
    path: OwnedObjectPath,
    kind: &'static str,
    ssid: &'static str,
    saved: Arc<Mutex<Vec<OwnedObjectPath>>>,
    calls: Recorder,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl SavedConnection {
    fn get_settings(&self) -> SettingsMap {
        let mut settings = SettingsMap::new();
        settings.insert(
            "connection".into(),
            HashMap::from([("type".into(), owned(Value::from(self.kind)))]),
        );
        if self.kind == "802-11-wireless" {
            settings.insert(
                "802-11-wireless".into(),
                HashMap::from([(
                    "ssid".into(),
                    owned(Value::from(self.ssid.as_bytes().to_vec())),
                )]),
            );
        }
        settings
    }

    fn delete(&self) {
        self.saved.lock().unwrap().retain(|path| *path != self.path);
        self.calls
            .0
            .lock()
            .unwrap()
            .deleted
            .push(self.path.to_string());
    }
}

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/3";
const PRIVACY: u32 = 0x1;
const PSK: u32 = 0x100;
const EAP: u32 = 0x200;
const SAE: u32 = 0x400;

/// A phone in range of: its home network on two access points (joined, saved), an open cafe,
/// a WPA3 neighbour, an office 802.1X network and a hidden network.
struct Phone {
    _temp: TestTempDir,
    _bus: PrivateBus,
    _service: zbus::Connection,
    services: DeviceServices,
    calls: Recorder,
}

async fn phone(deny: bool, wifi_adapter: bool) -> Phone {
    let temp = TestTempDir::new("device-wifi");
    let bus = PrivateBus::start(temp.path(), "system");
    let service = bus.serve("org.freedesktop.NetworkManager").await;
    let calls = Recorder::default();
    let server = service.object_server();
    let mut devices = vec![path("/org/freedesktop/NetworkManager/Devices/1")];
    server
        .at(devices[0].clone(), Device { kind: 32 })
        .await
        .unwrap();
    if wifi_adapter {
        devices.push(path(WLAN));
        server.at(WLAN, Device { kind: 2 }).await.unwrap();
    }
    let access_points = [
        ("Home", 70, PRIVACY, PSK),
        ("Home", 80, PRIVACY, PSK),
        ("Cafe", 90, 0, 0),
        ("Neighbour", 60, PRIVACY, SAE),
        ("Office", 40, PRIVACY, EAP),
        ("", 99, PRIVACY, PSK),
    ];
    let mut ap_paths = Vec::new();
    for (index, (ssid, strength, flags, rsn_flags)) in access_points.into_iter().enumerate() {
        let ap_path = path(&format!(
            "/org/freedesktop/NetworkManager/AccessPoint/{index}"
        ));
        server
            .at(
                ap_path.clone(),
                AccessPoint {
                    ssid,
                    strength,
                    flags,
                    rsn_flags,
                },
            )
            .await
            .unwrap();
        ap_paths.push(ap_path);
    }
    if wifi_adapter {
        server
            .at(
                WLAN,
                Wireless {
                    active: ap_paths[0].clone(),
                    access_points: ap_paths,
                    calls: calls.clone(),
                },
            )
            .await
            .unwrap();
    }
    let saved_paths = vec![
        path("/org/freedesktop/NetworkManager/Settings/1"),
        path("/org/freedesktop/NetworkManager/Settings/2"),
    ];
    let saved = Arc::new(Mutex::new(saved_paths.clone()));
    for (connection, kind, ssid) in [
        (&saved_paths[0], "802-3-ethernet", ""),
        (&saved_paths[1], "802-11-wireless", "Home"),
    ] {
        server
            .at(
                connection.clone(),
                SavedConnection {
                    path: connection.clone(),
                    kind,
                    ssid,
                    saved: saved.clone(),
                    calls: calls.clone(),
                },
            )
            .await
            .unwrap();
    }
    server
        .at(
            "/org/freedesktop/NetworkManager/Settings",
            Settings { saved },
        )
        .await
        .unwrap();
    server
        .at(
            "/org/freedesktop/NetworkManager",
            Manager {
                devices,
                enabled: true,
                deny,
                calls: calls.clone(),
            },
        )
        .await
        .unwrap();
    let services = DeviceServices::new(DeviceEnvironment {
        system_bus: BusAddress::At(bus.address.clone()),
        session_bus: BusAddress::At(bus.address.clone()),
        backlight_dir: temp.path().join("no-backlight"),
        runtime_dir: None,
    });
    Phone {
        _temp: temp,
        _bus: bus,
        _service: service,
        services,
        calls,
    }
}

impl Phone {
    async fn wifi(&self, command: WifiCommand) -> Result<WifiState, DaemonError> {
        match self.services.handle(DeviceCommand::Wifi(command)).await? {
            DeviceResult::Wifi { wifi } => Ok(wifi),
            other => panic!("expected the Wi-Fi state, got {other:?}"),
        }
    }

    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.0.lock().unwrap()
    }
}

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

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lists_each_network_once_joined_first_then_by_signal() {
    let phone = phone(false, true).await;

    let wifi = phone.wifi(WifiCommand::Status).await.unwrap();

    assert_eq!(
        wifi,
        WifiState {
            enabled: true,
            radio_available: true,
            networks: vec![
                network("Home", 80, WifiSecurity::Password, true, true),
                network("Cafe", 90, WifiSecurity::Open, false, false),
                network("Neighbour", 60, WifiSecurity::Password, false, false),
                network("Office", 40, WifiSecurity::Enterprise, false, false),
            ],
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_a_new_wpa3_network_sends_its_password_to_network_manager_only() {
    let phone = phone(false, true).await;

    let wifi = phone
        .wifi(WifiCommand::Connect {
            ssid: "Neighbour".into(),
            password: Some(WifiPassword::new("correct horse battery")),
        })
        .await
        .unwrap();

    let calls = phone.calls();
    let (settings, device, access_point) = &calls.added[0];
    assert_eq!(device, WLAN);
    assert_eq!(
        access_point,
        "/org/freedesktop/NetworkManager/AccessPoint/3"
    );
    let security = &settings["802-11-wireless-security"];
    assert_eq!(
        String::try_from(security["key-mgmt"].clone()).unwrap(),
        "sae"
    );
    assert_eq!(
        String::try_from(security["psk"].clone()).unwrap(),
        "correct horse battery"
    );
    let reply = serde_json::to_string(&DeviceResult::Wifi { wifi }).unwrap();
    assert!(!reply.contains("correct horse"), "{reply}");
    let request = DeviceCommand::Wifi(WifiCommand::Connect {
        ssid: "Neighbour".into(),
        password: Some(WifiPassword::new("correct horse battery")),
    });
    assert!(!format!("{request:?}").contains("correct horse"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_an_open_network_needs_no_password() {
    let phone = phone(false, true).await;

    phone
        .wifi(WifiCommand::Connect {
            ssid: "Cafe".into(),
            password: None,
        })
        .await
        .unwrap();

    let calls = phone.calls();
    let (settings, _, access_point) = &calls.added[0];
    assert!(
        settings.is_empty(),
        "an open network has no security settings"
    );
    assert_eq!(
        access_point,
        "/org/freedesktop/NetworkManager/AccessPoint/2"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joining_a_saved_network_uses_its_saved_settings() {
    let phone = phone(false, true).await;

    phone
        .wifi(WifiCommand::Connect {
            ssid: "Home".into(),
            password: None,
        })
        .await
        .unwrap();

    assert_eq!(
        phone.calls().activated,
        vec![(
            "/org/freedesktop/NetworkManager/Settings/2".to_owned(),
            WLAN.to_owned(),
            "/".to_owned()
        )]
    );
    assert!(phone.calls().added.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn joins_that_cannot_work_say_why_and_change_nothing() {
    let phone = phone(false, true).await;
    let join = |ssid: &str| WifiCommand::Connect {
        ssid: ssid.into(),
        password: None,
    };

    let (code_1, message_1) = code(phone.wifi(join("Neighbour")).await.unwrap_err());
    let (code_2, message_2) = code(phone.wifi(join("Office")).await.unwrap_err());
    let (code_3, message_3) = code(phone.wifi(join("Airport")).await.unwrap_err());

    assert_eq!(code_1, "wifi_password_required");
    assert_eq!(message_1, "Neighbour needs its password.");
    assert_eq!(code_2, "wifi_security_unsupported");
    assert!(
        message_2.contains("phone's own Wi-Fi settings"),
        "{message_2}"
    );
    assert_eq!(code_3, "wifi_network_not_in_range");
    assert_eq!(
        message_3,
        "No network named Airport is in range. Scan again or move closer."
    );
    assert!(phone.calls().added.is_empty() && phone.calls().activated.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forgetting_deletes_the_saved_network() {
    let phone = phone(false, true).await;

    let wifi = phone
        .wifi(WifiCommand::Forget {
            ssid: "Home".into(),
        })
        .await
        .unwrap();

    assert_eq!(
        phone.calls().deleted,
        vec!["/org/freedesktop/NetworkManager/Settings/2".to_owned()]
    );
    assert!(!wifi.networks[0].saved);
    let (code, message) = code(
        phone
            .wifi(WifiCommand::Forget {
                ssid: "Cafe".into(),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(
        (code.as_str(), message.as_str()),
        ("wifi_network_not_saved", "Cafe is not a saved network.")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_switch_and_scan_reach_network_manager() {
    let phone = phone(false, true).await;

    let wifi = phone
        .wifi(WifiCommand::SetEnabled { enabled: false })
        .await
        .unwrap();
    phone.wifi(WifiCommand::Scan).await.unwrap();

    assert!(!wifi.enabled);
    assert_eq!(phone.calls().scans, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_permission_says_how_to_grant_it() {
    let phone = phone(true, true).await;

    let (code, message) = code(
        phone
            .wifi(WifiCommand::Connect {
                ssid: "Cafe".into(),
                password: None,
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(code, "device_permission_denied");
    assert!(message.contains("50-chariox-device.rules"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_wifi_says_so() {
    let phone = phone(false, false).await;

    let (code, message) = code(phone.wifi(WifiCommand::Status).await.unwrap_err());

    assert_eq!(
        (code.as_str(), message.as_str()),
        ("wifi_absent", "This machine has no Wi-Fi adapter.")
    );
}
