// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Mobile data and the SIM against ModemManager and NetworkManager stand-ins served on a private
//! D-Bus with their own object paths, interfaces, property names and errors, so every call goes
//! over a real bus.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{
    MobileAccessTechnology, MobileCommand, MobileRegistration, MobileState, SimPin, SimPuk,
    SimState,
};
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

const MODEM: &str = "/org/freedesktop/ModemManager1/Modem/0";
const SIM: &str = "/org/freedesktop/ModemManager1/SIM/1";
const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/3";
const MODEM_DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/4";
const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
const PIN: &str = "4711";
const PUK: &str = "87654321";
// MMModemLock.
const LOCK_NONE: u32 = 1;
const LOCK_SIM_PIN: u32 = 2;
const LOCK_SIM_PIN2: u32 = 3;
const LOCK_SIM_PUK: u32 = 4;
const TECH_LTE: u32 = 1 << 14;
// NMDeviceState.
const DISCONNECTED: u32 = 30;
const ACTIVATED: u32 = 100;

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

fn settings_path(index: usize) -> OwnedObjectPath {
    path(&format!("/org/freedesktop/NetworkManager/Settings/{index}"))
}

/// Real NetworkManager (`NMSettingIPConfig::verify`) rejects any supplied `ipv4` or `ipv6`
/// dictionary that omits `method`.
fn validate_ip_methods(connection: &SettingsMap) -> zbus::fdo::Result<()> {
    for section in ["ipv4", "ipv6"] {
        if let Some(values) = connection.get(section) {
            let valid = values
                .get("method")
                .and_then(|value| value.downcast_ref::<&str>().ok())
                .is_some_and(|method| !method.is_empty());
            if !valid {
                return Err(zbus::fdo::Error::Failed(format!(
                    "{section}.method: property is missing"
                )));
            }
        }
    }
    Ok(())
}

/// What both services know, shared by their objects, and what Chariox asked of them.
struct World {
    unlock_required: u32,
    retries: HashMap<u32, u32>,
    sim_present: bool,
    own_numbers: Vec<String>,
    registration: u32,
    wwan_enabled: bool,
    /// The bus policy refuses the kernel's user.
    bus_denies: bool,
    connections: Vec<(OwnedObjectPath, SettingsMap)>,
    device_state: u32,
    active: OwnedObjectPath,
    expected_pin: String,
    pins_sent: Vec<String>,
    puks_sent: Vec<(String, String)>,
    activated: Vec<(String, String, String)>,
    added_and_activated: Vec<(SettingsMap, String, String)>,
    added: Vec<SettingsMap>,
    updated: Vec<String>,
    disconnects: usize,
    /// MMModem3gppPacketServiceState: 0 unknown, 1 detached, 2 attached.
    packet_service: u32,
    /// How NetworkManager reaches the internet.
    primary: &'static str,
    /// NetworkManager's "Metered": 1 yes, 2 no, 3 probably, 4 probably not, 0 not known.
    metered: u32,
    /// ModemManager does not answer in time.
    modem_busy: bool,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.ModemManager1.Error.MobileEquipment")]
enum MobileEquipmentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    IncorrectPassword(String),
    SimPuk(String),
}

struct Modem(Shared);

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem")]
impl Modem {
    #[zbus(property)]
    fn sim(&self) -> OwnedObjectPath {
        path(if self.0.get().sim_present { SIM } else { "/" })
    }
    #[zbus(property)]
    fn own_numbers(&self) -> Vec<String> {
        self.0.get().own_numbers.clone()
    }
    #[zbus(property)]
    fn unlock_required(&self) -> u32 {
        self.0.get().unlock_required
    }
    #[zbus(property)]
    fn unlock_retries(&self) -> HashMap<u32, u32> {
        self.0.get().retries.clone()
    }
    #[zbus(property)]
    fn state_failed_reason(&self) -> u32 {
        // MM_MODEM_STATE_FAILED_REASON_SIM_MISSING
        if self.0.get().sim_present {
            0
        } else {
            2
        }
    }
    #[zbus(property)]
    fn signal_quality(&self) -> (u32, bool) {
        let world = self.0.get();
        let up = world.registration != 0;
        (if up { 68 } else { 0 }, true)
    }
    #[zbus(property)]
    fn access_technologies(&self) -> u32 {
        if self.0.get().registration != 0 {
            TECH_LTE
        } else {
            0
        }
    }
}

/// Present only once the SIM is unlocked, like ModemManager's.
struct Modem3gpp(Shared);

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Modem3gpp")]
impl Modem3gpp {
    #[zbus(property)]
    fn registration_state(&self) -> u32 {
        self.0.get().registration
    }
    #[zbus(property)]
    fn operator_name(&self) -> String {
        "Vodafone.de".into()
    }
    #[zbus(property)]
    async fn packet_service_state(&self) -> u32 {
        let (busy, state) = {
            let world = self.0.get();
            (world.modem_busy, world.packet_service)
        };
        if busy {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        state
    }
}

struct Sim(Shared);

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sim")]
impl Sim {
    fn send_pin(&self, pin: String) -> Result<(), MobileEquipmentError> {
        let mut world = self.0.get();
        world.pins_sent.push(pin.clone());
        if world.unlock_required == LOCK_SIM_PUK {
            return Err(MobileEquipmentError::SimPuk("SIM PUK required".into()));
        }
        if pin == world.expected_pin {
            world.unlock_required = LOCK_NONE;
            world.retries.insert(LOCK_SIM_PIN, 3);
            return Ok(());
        }
        let left = world.retries[&LOCK_SIM_PIN] - 1;
        world.retries.insert(LOCK_SIM_PIN, left);
        if left == 0 {
            world.unlock_required = LOCK_SIM_PUK;
        }
        Err(MobileEquipmentError::IncorrectPassword(
            "Incorrect password".into(),
        ))
    }

    fn send_puk(&self, puk: String, pin: String) -> Result<(), MobileEquipmentError> {
        let mut world = self.0.get();
        world.puks_sent.push((puk.clone(), pin.clone()));
        if puk == PUK {
            world.expected_pin = pin;
            world.unlock_required = LOCK_NONE;
            world.retries.insert(LOCK_SIM_PIN, 3);
            world.retries.insert(LOCK_SIM_PUK, 10);
            return Ok(());
        }
        let left = world.retries[&LOCK_SIM_PUK].saturating_sub(1);
        world.retries.insert(LOCK_SIM_PUK, left);
        Err(MobileEquipmentError::IncorrectPassword(
            "Incorrect password".into(),
        ))
    }
}

struct Manager(Shared);

impl Manager {
    fn activate(world: &mut World) -> OwnedObjectPath {
        world.device_state = ACTIVATED;
        world.active = path(ACTIVE);
        path(ACTIVE)
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        vec![path(WLAN), path(MODEM_DEVICE)]
    }

    fn activate_connection(
        &self,
        connection: OwnedObjectPath,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
    ) -> OwnedObjectPath {
        let mut world = self.0.get();
        world.activated.push((
            connection.to_string(),
            device.to_string(),
            specific_object.to_string(),
        ));
        Self::activate(&mut world)
    }

    fn add_and_activate_connection(
        &self,
        connection: SettingsMap,
        device: OwnedObjectPath,
        specific_object: OwnedObjectPath,
    ) -> zbus::fdo::Result<(OwnedObjectPath, OwnedObjectPath)> {
        validate_ip_methods(&connection)?;
        let mut world = self.0.get();
        let saved = settings_path(world.connections.len() + 1);
        world.connections.push((saved.clone(), connection.clone()));
        world.added_and_activated.push((
            connection,
            device.to_string(),
            specific_object.to_string(),
        ));
        Ok((saved, Self::activate(&mut world)))
    }

    #[zbus(property)]
    fn primary_connection_type(&self) -> String {
        self.0.get().primary.into()
    }

    #[zbus(property)]
    fn metered(&self) -> u32 {
        self.0.get().metered
    }
    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        self.0.get().wwan_enabled
    }
    #[zbus(property)]
    fn set_wwan_enabled(&mut self, enabled: bool) -> zbus::fdo::Result<()> {
        let mut world = self.0.get();
        if world.bus_denies {
            return Err(zbus::fdo::Error::AccessDenied(
                "Rejected send message, 2 matched rules".into(),
            ));
        }
        world.wwan_enabled = enabled;
        Ok(())
    }
}

struct Device {
    modem: bool,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    fn disconnect(&self) {
        let mut world = self.world.get();
        world.disconnects += 1;
        world.device_state = DISCONNECTED;
        world.active = path("/");
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        if self.modem {
            8
        } else {
            2
        }
    }
    #[zbus(property)]
    fn udi(&self) -> String {
        if self.modem {
            MODEM.into()
        } else {
            "/sys/devices/platform/soc/18800000.wifi/net/wlan0".into()
        }
    }
    #[zbus(property)]
    fn interface(&self) -> String {
        if self.modem { "qrtr0" } else { "wlan0" }.into()
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.modem {
            self.world.get().device_state
        } else {
            ACTIVATED
        }
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        if self.modem {
            self.world.get().active.clone()
        } else {
            path("/org/freedesktop/NetworkManager/ActiveConnection/9")
        }
    }
}

struct Settings(Shared);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Settings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        self.0
            .get()
            .connections
            .iter()
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn add_connection(&self, connection: SettingsMap) -> zbus::fdo::Result<OwnedObjectPath> {
        validate_ip_methods(&connection)?;
        let mut world = self.0.get();
        let saved = settings_path(world.connections.len() + 1);
        world.connections.push((saved.clone(), connection.clone()));
        world.added.push(connection);
        Ok(saved)
    }
}

/// Serves whichever saved connection the world holds at its path.
struct SavedConnection {
    path: OwnedObjectPath,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl SavedConnection {
    fn get_settings(&self) -> SettingsMap {
        let world = self.world.get();
        let (_, settings) = world
            .connections
            .iter()
            .find(|(path, _)| *path == self.path)
            .expect("only listed connections are read");
        settings.clone()
    }

    fn update(&self, properties: SettingsMap) {
        let mut world = self.world.get();
        world.updated.push(self.path.to_string());
        let saved = world
            .connections
            .iter_mut()
            .find(|(path, _)| *path == self.path)
            .expect("only listed connections are updated");
        saved.1 = properties;
    }
}

fn saved(kind: &str, extra: &[(&str, &str, Value<'_>)]) -> SettingsMap {
    let mut settings = SettingsMap::new();
    settings.insert(
        "connection".into(),
        HashMap::from([("type".into(), owned(Value::from(kind)))]),
    );
    for (section, key, value) in extra {
        settings
            .entry((*section).to_owned())
            .or_default()
            .insert((*key).to_owned(), owned(value.try_clone().unwrap()));
    }
    settings
}

#[derive(Clone, Copy, PartialEq)]
enum Card {
    Ready,
    PinLocked,
    PukLocked,
    Missing,
}

struct Setup {
    modem: bool,
    card: Card,
    registration: u32,
    wwan_enabled: bool,
    /// A saved mobile connection: Settings/2, with this autoconnect, and connected when true.
    saved_data: Option<(bool, bool)>,
}

const HOME: u32 = 1;
const ROAMING: u32 = 5;

impl Default for Setup {
    fn default() -> Self {
        Self {
            modem: true,
            card: Card::Ready,
            registration: HOME,
            wwan_enabled: true,
            saved_data: None,
        }
    }
}

struct Phone {
    _temp: TestTempDir,
    _bus: PrivateBus,
    _modem_manager: zbus::Connection,
    _network_manager: zbus::Connection,
    services: DeviceServices,
    world: Shared,
}

/// A phone with Wi-Fi and a saved home network; its modem, SIM and data connection per `setup`.
/// A USB modem's mobile connection (bound to wwan9) is saved too and must never be touched.
async fn phone(setup: Setup) -> Phone {
    let temp = TestTempDir::new("device-mobile");
    let bus = PrivateBus::start(temp.path(), "system");
    let modem_manager = bus.serve("org.freedesktop.ModemManager1").await;
    let network_manager = bus.serve("org.freedesktop.NetworkManager").await;
    let mut connections = vec![(
        settings_path(1),
        saved(
            "802-11-wireless",
            &[("802-11-wireless", "ssid", Value::from(b"Home".to_vec()))],
        ),
    )];
    let mut device_state = DISCONNECTED;
    let mut active = path("/");
    if let Some((autoconnect, connected)) = setup.saved_data {
        connections.push((
            settings_path(2),
            saved(
                "gsm",
                &[
                    ("connection", "autoconnect", Value::from(autoconnect)),
                    ("gsm", "apn", Value::from("web.vodafone.de")),
                ],
            ),
        ));
        if connected {
            device_state = ACTIVATED;
            active = path(ACTIVE);
        }
    }
    connections.push((
        settings_path(connections.len() + 1),
        saved(
            "gsm",
            &[("connection", "interface-name", Value::from("wwan9"))],
        ),
    ));
    let unlock_required = match setup.card {
        Card::Ready => LOCK_SIM_PIN2,
        Card::PinLocked => LOCK_SIM_PIN,
        Card::PukLocked => LOCK_SIM_PUK,
        Card::Missing => 0,
    };
    let registered = setup.card == Card::Ready;
    let world = Shared(Arc::new(Mutex::new(World {
        unlock_required,
        retries: HashMap::from([(LOCK_SIM_PIN, 3), (LOCK_SIM_PUK, 10)]),
        sim_present: setup.card != Card::Missing,
        own_numbers: Vec::new(),
        registration: if registered { setup.registration } else { 0 },
        wwan_enabled: setup.wwan_enabled,
        bus_denies: false,
        connections,
        device_state,
        active,
        expected_pin: PIN.to_owned(),
        pins_sent: Vec::new(),
        puks_sent: Vec::new(),
        activated: Vec::new(),
        added_and_activated: Vec::new(),
        added: Vec::new(),
        updated: Vec::new(),
        disconnects: 0,
        packet_service: 2,
        primary: "gsm",
        metered: 0,
        modem_busy: false,
    })));

    let server = modem_manager.object_server();
    if setup.modem {
        server.at(MODEM, Modem(world.clone())).await.unwrap();
        if registered {
            server.at(MODEM, Modem3gpp(world.clone())).await.unwrap();
        }
        server.at(SIM, Sim(world.clone())).await.unwrap();
    }
    server
        .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
        .await
        .unwrap();

    let server = network_manager.object_server();
    server
        .at("/org/freedesktop/NetworkManager", Manager(world.clone()))
        .await
        .unwrap();
    for (device, modem) in [(WLAN, false), (MODEM_DEVICE, true)] {
        let world = world.clone();
        server.at(device, Device { modem, world }).await.unwrap();
    }
    server
        .at(
            "/org/freedesktop/NetworkManager/Settings",
            Settings(world.clone()),
        )
        .await
        .unwrap();
    for index in 1..=6 {
        let saved = SavedConnection {
            path: settings_path(index),
            world: world.clone(),
        };
        server.at(settings_path(index), saved).await.unwrap();
    }

    let services = DeviceServices::new(bus.environment(temp.path()));
    Phone {
        _temp: temp,
        _bus: bus,
        _modem_manager: modem_manager,
        _network_manager: network_manager,
        services,
        world,
    }
}

impl Phone {
    async fn mobile(&self, command: MobileCommand) -> Result<MobileState, DaemonError> {
        match self.services.handle(DeviceCommand::Mobile(command)).await? {
            DeviceResult::Mobile { mobile } => Ok(mobile),
            other => panic!("expected the mobile state, got {other:?}"),
        }
    }

    async fn data(&self, on: bool) -> Result<MobileState, DaemonError> {
        self.mobile(MobileCommand::SetDataEnabled { on }).await
    }

    async fn unlock(&self, pin: &str) -> Result<MobileState, DaemonError> {
        self.mobile(MobileCommand::UnlockSim {
            pin: SimPin::new(pin),
        })
        .await
    }

    async fn unlock_puk(&self, puk: &str, new_pin: &str) -> Result<MobileState, DaemonError> {
        self.mobile(MobileCommand::UnlockSimPuk {
            puk: SimPuk::new(puk),
            new_pin: SimPin::new(new_pin),
        })
        .await
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.get()
    }

    fn setting(&self, connection: usize, section: &str, key: &str) -> Option<OwnedValue> {
        let world = self.world();
        let (_, settings) = world
            .connections
            .iter()
            .find(|(path, _)| *path == settings_path(connection))
            .expect("the connection is saved");
        settings.get(section)?.get(key).cloned()
    }
}

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn flag(value: Option<OwnedValue>) -> bool {
    bool::try_from(value.expect("the setting is saved")).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_a_ready_sim_on_its_home_network() {
    let phone = phone(Setup::default()).await;

    let mobile = phone.mobile(MobileCommand::Status).await.unwrap();

    assert_eq!(
        mobile,
        MobileState {
            sim: SimState::Ready,
            own_number: None,
            operator: Some("Vodafone.de".into()),
            registration: MobileRegistration::Home,
            access_technology: Some(MobileAccessTechnology::G4),
            signal_percent: 68,
            data_enabled: false,
            data_connected: false,
            data_roaming_allowed: false,
        }
    );
    let wire = serde_json::to_value(DeviceResult::Mobile { mobile }).unwrap();
    assert_eq!(wire["op"], "mobile");
    assert_eq!(wire["mobile"]["sim"]["state"], "ready");
    assert_eq!(wire["mobile"]["access_technology"], "4g");
    assert_eq!(wire["mobile"]["registration"], "home");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mobile_status_reports_the_first_own_number_only_for_a_ready_sim() {
    let phone = phone(Setup::default()).await;
    let status = || async {
        let mobile = phone.mobile(MobileCommand::Status).await.unwrap();
        serde_json::to_value(DeviceResult::Mobile { mobile }).unwrap()
    };
    let fixture = "+12025550123";
    assert!(status().await["mobile"].get("own_number").is_none());
    phone.world().own_numbers = vec!["  ".into(), format!(" {fixture} "), "+12025550124".into()];
    assert_eq!(status().await["mobile"]["own_number"], fixture);
    phone.world().own_numbers = vec![String::new()];
    assert!(status().await["mobile"].get("own_number").is_none());
    phone.world().own_numbers = vec![fixture.into()];
    phone.world().unlock_required = LOCK_SIM_PIN;
    assert!(status().await["mobile"].get("own_number").is_none());
    phone.world().sim_present = false;
    assert!(status().await["mobile"].get("own_number").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_a_pin_locked_sim_with_its_tries_left() {
    let phone = phone(Setup {
        card: Card::PinLocked,
        ..Setup::default()
    })
    .await;

    let mobile = phone.mobile(MobileCommand::Status).await.unwrap();

    assert_eq!(
        mobile.sim,
        SimState::PinRequired {
            retries_left: Some(3)
        }
    );
    assert_eq!(
        (
            mobile.operator,
            mobile.registration,
            mobile.access_technology
        ),
        (None, MobileRegistration::None, None)
    );
    let wire = serde_json::to_value(&mobile.sim).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"state": "pin_required", "retries_left": 3})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_sim_status_says_so_and_data_stays_off() {
    let phone = phone(Setup {
        card: Card::Missing,
        ..Setup::default()
    })
    .await;

    let mobile = phone.mobile(MobileCommand::Status).await.unwrap();
    let (code, message) = code(phone.data(true).await.unwrap_err());

    assert_eq!(mobile.sim, SimState::Missing);
    assert_eq!(mobile.registration, MobileRegistration::None);
    assert_eq!(
        (code.as_str(), message.as_str()),
        (
            "sim_missing",
            "No SIM card is in the phone. Insert one and try again."
        )
    );
    let world = phone.world();
    assert!(world.added_and_activated.is_empty() && world.activated.is_empty());
}

async fn ensure_default(phone: &Phone) -> mobile::DefaultData {
    let bus = phone.services.system(Duration::from_secs(5)).await.unwrap();
    mobile::Mobile::new(&bus)
        .ensure_default_data()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ready_sim_with_no_mobile_connection_gets_the_default_one_with_data_on() {
    let phone = phone(Setup::default()).await;

    assert_eq!(ensure_default(&phone).await, mobile::DefaultData::Created);

    let world = phone.world();
    assert_eq!(world.added.len(), 1);
    let settings = &world.added[0];
    let text = |section: &str, key: &str| String::try_from(settings[section][key].clone()).unwrap();
    let flag = |section: &str, key: &str| bool::try_from(settings[section][key].clone()).unwrap();
    assert_eq!(text("connection", "type"), "gsm");
    assert_eq!(text("connection", "id"), "Mobile data");
    assert!(flag("connection", "autoconnect"), "data starts on");
    assert!(
        flag("gsm", "auto-config"),
        "NetworkManager picks the carrier's APN"
    );
    assert!(flag("gsm", "home-only"), "roaming starts forbidden");
    // Wi-Fi's route priority is 600: the lower number wins, so Wi-Fi keeps the default route.
    for section in ["ipv4", "ipv6"] {
        assert_eq!(
            text(section, "method"),
            "auto",
            "NetworkManager requires {section}.method whenever the {section} section is supplied"
        );
        assert_eq!(
            i64::try_from(settings[section]["route-metric"].clone()).unwrap(),
            1100,
            "{section} mobile data sits below Wi-Fi"
        );
    }
    assert!(
        world.activated.is_empty(),
        "NetworkManager brings it up itself"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_connection_is_made_once() {
    let phone = phone(Setup::default()).await;

    assert_eq!(ensure_default(&phone).await, mobile::DefaultData::Created);
    assert_eq!(
        ensure_default(&phone).await,
        mobile::DefaultData::AlreadyExists
    );

    assert_eq!(phone.world().added.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mobile_connection_the_person_switched_off_is_left_alone() {
    let phone = phone(Setup {
        saved_data: Some((false, false)),
        ..Setup::default()
    })
    .await;

    assert_eq!(
        ensure_default(&phone).await,
        mobile::DefaultData::AlreadyExists
    );

    let world = phone.world();
    assert!(world.added.is_empty() && world.added_and_activated.is_empty());
    assert!(world.updated.is_empty());
    drop(world);
    assert!(!flag(phone.setting(2, "connection", "autoconnect")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_ready_sim_no_connection_is_made() {
    for card in [Card::Missing, Card::PinLocked] {
        let phone = phone(Setup {
            card,
            ..Setup::default()
        })
        .await;

        assert_eq!(
            ensure_default(&phone).await,
            mobile::DefaultData::SimNotReady
        );
        assert!(phone.world().added.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_modem_makes_no_connection() {
    let phone = phone(Setup {
        modem: false,
        ..Setup::default()
    })
    .await;
    let bus = phone.services.system(Duration::from_secs(5)).await.unwrap();

    assert!(mobile::Mobile::new(&bus)
        .ensure_default_data()
        .await
        .is_err());
    assert!(phone.world().added.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_modem_says_so() {
    let phone = phone(Setup {
        modem: false,
        ..Setup::default()
    })
    .await;

    let (code, message) = code(phone.mobile(MobileCommand::Status).await.unwrap_err());

    assert_eq!(
        (code.as_str(), message.as_str()),
        ("mobile_absent", "This machine has no mobile modem.")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_on_creates_the_mobile_connection_once_and_reuses_it_after_off() {
    let phone = phone(Setup {
        wwan_enabled: false,
        ..Setup::default()
    })
    .await;

    let on = phone.data(true).await.unwrap();

    assert!(on.data_enabled && on.data_connected, "{on:?}");
    {
        let world = phone.world();
        assert!(world.wwan_enabled);
        assert_eq!(world.added_and_activated.len(), 1);
        let (settings, device, specific_object) = &world.added_and_activated[0];
        assert_eq!(
            (device.as_str(), specific_object.as_str()),
            (MODEM_DEVICE, "/")
        );
        let text =
            |section: &str, key: &str| String::try_from(settings[section][key].clone()).unwrap();
        let flag =
            |section: &str, key: &str| bool::try_from(settings[section][key].clone()).unwrap();
        assert_eq!(text("connection", "type"), "gsm");
        assert!(flag("connection", "autoconnect"));
        assert!(
            flag("gsm", "auto-config"),
            "NetworkManager picks the APN for the carrier"
        );
        assert!(!settings["gsm"].contains_key("apn"));
        assert!(flag("gsm", "home-only"), "roaming starts forbidden");
    }

    let off = phone.data(false).await.unwrap();

    assert!(!off.data_enabled && !off.data_connected, "{off:?}");
    assert_eq!(phone.world().disconnects, 1);
    assert!(phone.world().wwan_enabled, "off never turns the modem off");
    // Settings/1 is Wi-Fi and Settings/2 the USB modem's; the created connection is Settings/3.
    assert!(!flag(phone.setting(3, "connection", "autoconnect")));

    let again = phone.data(true).await.unwrap();

    assert!(again.data_enabled && again.data_connected, "{again:?}");
    let world = phone.world();
    assert_eq!(world.added_and_activated.len(), 1);
    assert_eq!(
        world.activated,
        vec![(
            settings_path(3).to_string(),
            MODEM_DEVICE.to_owned(),
            "/".to_owned()
        )]
    );
    assert!(
        !world.updated.contains(&settings_path(2).to_string()),
        "a USB modem's connection is not this modem's"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_on_turns_on_the_saved_mobile_connection() {
    let phone = phone(Setup {
        saved_data: Some((false, false)),
        ..Setup::default()
    })
    .await;

    let before = phone.mobile(MobileCommand::Status).await.unwrap();
    let on = phone.data(true).await.unwrap();

    assert!(!before.data_enabled);
    assert!(on.data_enabled && on.data_connected, "{on:?}");
    assert!(flag(phone.setting(2, "connection", "autoconnect")));
    let world = phone.world();
    assert!(world.added_and_activated.is_empty());
    assert_eq!(world.updated, vec![settings_path(2).to_string()]);
    assert_eq!(world.activated[0].0, settings_path(2).to_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roaming_is_the_mobile_connections_home_only_setting() {
    let phone = phone(Setup::default()).await;

    let allowed = phone
        .mobile(MobileCommand::SetDataRoaming { allowed: true })
        .await
        .unwrap();

    assert!(allowed.data_roaming_allowed && !allowed.data_enabled);
    {
        let world = phone.world();
        assert_eq!(world.added.len(), 1, "saved, not switched on");
        assert!(world.activated.is_empty() && world.added_and_activated.is_empty());
    }
    assert!(!flag(phone.setting(3, "gsm", "home-only")));
    assert!(!flag(phone.setting(3, "connection", "autoconnect")));

    let forbidden = phone
        .mobile(MobileCommand::SetDataRoaming { allowed: false })
        .await
        .unwrap();

    assert!(!forbidden.data_roaming_allowed);
    assert!(flag(phone.setting(3, "gsm", "home-only")));
    assert!(
        phone.world().activated.is_empty(),
        "at home nothing restarts"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forbidding_roaming_while_roaming_restarts_data_once_under_the_new_setting() {
    let phone = phone(Setup {
        registration: ROAMING,
        saved_data: Some((true, true)),
        ..Setup::default()
    })
    .await;

    let mobile = phone
        .mobile(MobileCommand::SetDataRoaming { allowed: false })
        .await
        .unwrap();
    phone
        .mobile(MobileCommand::SetDataRoaming { allowed: false })
        .await
        .unwrap();

    assert_eq!(mobile.registration, MobileRegistration::Roaming);
    assert!(!mobile.data_roaming_allowed);
    assert!(flag(phone.setting(2, "gsm", "home-only")));
    assert_eq!(
        phone.world().activated,
        vec![(
            settings_path(2).to_string(),
            MODEM_DEVICE.to_owned(),
            "/".to_owned()
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_right_pin_unlocks_the_sim() {
    let phone = phone(Setup {
        card: Card::PinLocked,
        ..Setup::default()
    })
    .await;

    let mobile = phone.unlock(PIN).await.unwrap();
    let unlocked_again = phone.unlock(PIN).await.unwrap();

    assert_eq!(mobile.sim, SimState::Ready);
    assert_eq!(unlocked_again.sim, SimState::Ready);
    assert_eq!(
        phone.world().pins_sent,
        vec![PIN.to_owned()],
        "an unlocked SIM gets no PIN"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_pins_count_down_to_the_puk() {
    let phone = phone(Setup {
        card: Card::PinLocked,
        ..Setup::default()
    })
    .await;

    let (malformed, _) = code(phone.unlock("12").await.unwrap_err());
    let (first, first_message) = code(phone.unlock("0000").await.unwrap_err());
    let (_, second_message) = code(phone.unlock("1111").await.unwrap_err());
    let (third, third_message) = code(phone.unlock("2222").await.unwrap_err());
    let status = phone.mobile(MobileCommand::Status).await.unwrap();

    assert_eq!(malformed, "sim_pin_invalid");
    assert_eq!(first, "sim_pin_wrong");
    assert_eq!(
        first_message,
        "That SIM PIN is wrong. 2 tries are left before the SIM is blocked and needs its PUK from your carrier."
    );
    assert!(second_message.contains("1 try is left"), "{second_message}");
    assert_eq!(third, "sim_puk_required");
    assert!(
        third_message.contains("PUK from your carrier"),
        "{third_message}"
    );
    assert_eq!(
        status.sim,
        SimState::PukRequired {
            retries_left: Some(10)
        }
    );
    assert_eq!(
        phone.world().pins_sent,
        vec!["0000", "1111", "2222"],
        "a malformed PIN never reaches the SIM"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_puk_locked_sim_sends_the_person_to_their_carrier() {
    let phone = phone(Setup {
        card: Card::PukLocked,
        ..Setup::default()
    })
    .await;

    let (unlock, message) = code(phone.unlock(PIN).await.unwrap_err());
    let (data, _) = code(phone.data(true).await.unwrap_err());

    assert_eq!(unlock, "sim_puk_required");
    assert!(
        message.contains("Get the PUK from your carrier"),
        "{message}"
    );
    assert_eq!(data, "sim_puk_required");
    assert!(phone.world().pins_sent.is_empty());
    assert!(phone.world().added_and_activated.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_permission_says_what_to_do() {
    let phone = phone(Setup {
        wwan_enabled: false,
        ..Setup::default()
    })
    .await;
    phone.world().bus_denies = true;

    let refusal = code(phone.data(true).await.unwrap_err());

    assert_eq!(
        refusal,
        (
            "device_permission_denied".to_owned(),
            "This machine does not let Chariox change mobile data or the SIM. Use the machine's own settings, or ask whoever set it up to allow this for Chariox.".to_owned()
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_right_puk_unlocks_a_puk_locked_sim_and_sets_the_new_pin() {
    let phone = phone(Setup {
        card: Card::PukLocked,
        ..Setup::default()
    })
    .await;

    let mobile = phone.unlock_puk(PUK, "2468").await.unwrap();
    let unlocked_again = phone.unlock_puk(PUK, "2468").await.unwrap();

    assert_eq!(mobile.sim, SimState::Ready);
    assert_eq!(unlocked_again.sim, SimState::Ready);
    assert_eq!(
        phone.world().puks_sent,
        vec![(PUK.to_owned(), "2468".to_owned())],
        "an unlocked SIM gets no PUK"
    );
    assert_eq!(phone.world().expected_pin, "2468");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_puks_count_down_to_permanently_blocked_and_malformed_input_never_reaches_the_sim() {
    let phone = phone(Setup {
        card: Card::PukLocked,
        ..Setup::default()
    })
    .await;
    phone.world().retries.insert(LOCK_SIM_PUK, 2);

    let (short_puk, _) = code(phone.unlock_puk("1234", "2468").await.unwrap_err());
    let (bad_pin, _) = code(phone.unlock_puk(PUK, "12").await.unwrap_err());
    let (first, first_message) = code(phone.unlock_puk("11111111", "2468").await.unwrap_err());
    let (second, second_message) = code(phone.unlock_puk("22222222", "2468").await.unwrap_err());
    let (after_blocked, _) = code(phone.unlock_puk(PUK, "2468").await.unwrap_err());

    assert_eq!(short_puk, "sim_puk_invalid");
    assert_eq!(bad_pin, "sim_pin_invalid");
    assert_eq!(first, "sim_puk_wrong");
    assert!(first_message.contains("1 try is left"), "{first_message}");
    assert_eq!(second, "sim_puk_blocked");
    assert!(
        second_message.contains("permanently blocked"),
        "{second_message}"
    );
    assert_eq!(after_blocked, "sim_puk_blocked");
    assert_eq!(
        phone.world().puks_sent,
        vec![
            ("11111111".to_owned(), "2468".to_owned()),
            ("22222222".to_owned(), "2468".to_owned()),
        ],
        "malformed inputs and a 0-try SIM never reach SendPuk"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unlock_sim_puk_refuses_pin_locked_or_missing_sim() {
    let pin_locked = phone(Setup {
        card: Card::PinLocked,
        ..Setup::default()
    })
    .await;
    let (pin_code, _) = code(pin_locked.unlock_puk(PUK, "2468").await.unwrap_err());
    assert_eq!(pin_code, "sim_pin_required");
    assert!(pin_locked.world().puks_sent.is_empty());

    let missing = phone(Setup {
        card: Card::Missing,
        ..Setup::default()
    })
    .await;
    let (missing_code, _) = code(missing.unlock_puk(PUK, "2468").await.unwrap_err());
    assert_eq!(missing_code, "sim_missing");
    assert!(missing.world().puks_sent.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modem_selection_prefers_a_modem_with_a_sim_over_a_stale_sim_missing_modem() {
    let phone = phone(Setup {
        card: Card::Missing,
        ..Setup::default()
    })
    .await;
    // Register a second modem object (/Modem/1) that holds a PIN-locked SIM, mimicking a
    // hot-swap where the old /Modem/0 stayed failed with sim-missing while /Modem/1 came up.
    let live_world = Shared(Arc::new(Mutex::new(World {
        unlock_required: LOCK_SIM_PIN,
        retries: HashMap::from([(LOCK_SIM_PIN, 3), (LOCK_SIM_PUK, 10)]),
        sim_present: true,
        own_numbers: Vec::new(),
        registration: 0,
        wwan_enabled: true,
        bus_denies: false,
        connections: Vec::new(),
        device_state: DISCONNECTED,
        active: path("/"),
        expected_pin: PIN.to_owned(),
        pins_sent: Vec::new(),
        puks_sent: Vec::new(),
        activated: Vec::new(),
        added_and_activated: Vec::new(),
        added: Vec::new(),
        updated: Vec::new(),
        disconnects: 0,
        packet_service: 2,
        primary: "gsm",
        metered: 0,
        modem_busy: false,
    })));
    phone
        ._modem_manager
        .object_server()
        .at("/org/freedesktop/ModemManager1/Modem/1", Modem(live_world))
        .await
        .unwrap();

    let mobile = phone.mobile(MobileCommand::Status).await.unwrap();
    assert_eq!(
        mobile.sim,
        SimState::PinRequired {
            retries_left: Some(3)
        }
    );
}

#[test]
fn the_sim_pin_is_redacted_in_debug() {
    let command: DeviceCommand = serde_json::from_value(serde_json::json!({
        "op": "mobile", "action": "unlock_sim", "pin": "4711"
    }))
    .unwrap();

    assert_eq!(
        command,
        DeviceCommand::Mobile(MobileCommand::UnlockSim {
            pin: SimPin::new("4711")
        })
    );
    assert!(!format!("{command:?}").contains("4711"));
}

#[test]
fn the_sim_puk_and_new_pin_are_redacted_in_debug() {
    let command: DeviceCommand = serde_json::from_value(serde_json::json!({
        "op": "mobile",
        "action": "unlock_sim_puk",
        "puk": "87654321",
        "new_pin": "2468"
    }))
    .unwrap();

    assert_eq!(
        command,
        DeviceCommand::Mobile(MobileCommand::UnlockSimPuk {
            puk: SimPuk::new("87654321"),
            new_pin: SimPin::new("2468"),
        })
    );
    let debug = format!("{command:?}");
    assert!(!debug.contains("87654321"));
    assert!(!debug.contains("2468"));
}

#[tokio::test]
async fn row_1568_only_a_call_that_cuts_the_mobile_data_in_use_counts_as_data_cut() {
    let phone = phone(Setup::default()).await;
    // (how it reaches the internet, packet service, data cut)
    for (primary, packet_service, cut) in [
        ("gsm", 2, false), // attached, as before a call and on a network that keeps data during calls
        ("gsm", 1, true),
        ("", 1, true), // NetworkManager has let the mobile connection go
        ("", 2, false),
        ("802-11-wireless", 1, false),
        ("802-3-ethernet", 1, false),
        ("wireguard", 1, false), // what it runs over is not known
        ("gsm", 0, false),
    ] {
        {
            let mut world = phone.world();
            world.primary = primary;
            world.packet_service = packet_service;
        }
        assert_eq!(
            phone.services.mobile_data_cut().await,
            cut,
            "{primary:?} with packet service {packet_service}"
        );
    }
}

/// Both kinds of call as the phone reported them in real calls: over 4G the network keeps the data all the time, on the
/// old network it takes the data away before the first ring. A 4G call can also drop to the old network in the middle.
#[tokio::test]
async fn row_1801_only_a_call_that_really_cuts_the_internet_counts_also_when_it_drops_from_4g() {
    const ATTACHED: u32 = 2;
    const DETACHED: u32 = 1;
    let phone = phone(Setup::default()).await;
    let cut = |packet_service| {
        phone.world().primary = "gsm";
        phone.world().packet_service = packet_service;
        phone.services.mobile_data_cut()
    };
    for (call, seen) in [
        ("over 4G", [ATTACHED, ATTACHED, ATTACHED, ATTACHED]),
        (
            "on the old network",
            [ATTACHED, DETACHED, DETACHED, ATTACHED],
        ),
        ("dropped from 4G", [ATTACHED, ATTACHED, DETACHED, ATTACHED]),
    ] {
        for (moment, packet_service) in ["before", "rings", "connected", "after"].iter().zip(seen) {
            assert_eq!(
                cut(packet_service).await,
                packet_service == DETACHED,
                "a call {call}: {moment}"
            );
        }
    }
}

#[tokio::test]
async fn row_1568_a_machine_that_does_not_say_or_not_in_time_has_no_data_cut() {
    let slow = phone(Setup::default()).await;
    {
        let mut world = slow.world();
        world.packet_service = 1;
        world.modem_busy = true;
    }
    let asked = std::time::Instant::now();
    assert!(!slow.services.mobile_data_cut().await);
    assert!(asked.elapsed() < std::time::Duration::from_millis(900));

    let no_modem = phone(Setup {
        modem: false,
        ..Setup::default()
    })
    .await;
    assert!(!no_modem.services.mobile_data_cut().await);
}

#[tokio::test]
async fn row_1974_a_large_download_knows_when_it_would_cost_mobile_data() {
    let phone = phone(Setup::default()).await;
    // (how it reaches the internet, what NetworkManager says about it, costs mobile data)
    for (primary, metered, costs) in [
        ("gsm", 3, true),
        ("gsm", 0, true),
        ("802-11-wireless", 4, false),
        ("802-11-wireless", 0, false),
        ("802-11-wireless", 1, true), // the person marked it
        ("802-11-wireless", 3, true), // the hotspot of another phone
        ("wireguard", 3, true),       // a tunnel over one of these
        ("802-3-ethernet", 4, false),
    ] {
        {
            let mut world = phone.world();
            world.primary = primary;
            world.metered = metered;
        }
        assert_eq!(
            phone.services.over_mobile_data().await,
            Some(costs),
            "{primary:?}, metered {metered}"
        );
    }
}

#[tokio::test]
async fn row_2540_modem_service_name_loss_and_return_recovers_mobile_state() {
    let phone = phone(Setup::default()).await;
    let initial = phone.mobile(MobileCommand::Status).await.unwrap();
    assert_eq!(initial.registration, MobileRegistration::Home);
    assert_eq!(initial.sim, SimState::Ready);

    // ModemManager loses its D-Bus name: the kernel reports mobile_unavailable rather than crashing.
    phone
        ._modem_manager
        .release_name("org.freedesktop.ModemManager1")
        .await
        .unwrap();
    let (err_code, _) = code(phone.mobile(MobileCommand::Status).await.unwrap_err());
    assert_eq!(err_code, "mobile_unavailable");

    // A fresh ModemManager connection takes the bus name again: the kernel recovers immediately.
    let recovered_mm = phone._bus.serve("org.freedesktop.ModemManager1").await;
    let server = recovered_mm.object_server();
    server.at(MODEM, Modem(phone.world.clone())).await.unwrap();
    server
        .at(MODEM, Modem3gpp(phone.world.clone()))
        .await
        .unwrap();
    server.at(SIM, Sim(phone.world.clone())).await.unwrap();
    server
        .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
        .await
        .unwrap();

    let back = phone.mobile(MobileCommand::Status).await.unwrap();
    assert_eq!(back.registration, MobileRegistration::Home);
    assert_eq!(back.sim, SimState::Ready);
}
