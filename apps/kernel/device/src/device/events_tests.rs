//! Device events against stand-ins for UPower, ModemManager, NetworkManager and BlueZ on a
//! private bus: each serves what the watcher reads under the real names, paths and interfaces,
//! and says its changes with the real signals.
use super::test_bus::PrivateBus;
use super::test_services::*;
use super::*;
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Notify};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

/// Short enough for a test, long enough that two signals sent one after the other fall in it.
const HOLD: Duration = Duration::from_secs(1);

struct Machine {
    _temp: TestTempDir,
    bus: PrivateBus,
    reported: mpsc::Receiver<DeviceSignal>,
    watcher: tokio::task::JoinHandle<()>,
}

/// A machine whose system bus is a private one, with the kernel's watcher running on it.
fn machine() -> Machine {
    let temp = TestTempDir::new("device-events");
    let bus = PrivateBus::start(temp.path(), "system");
    let mut environment = bus.environment(temp.path());
    environment.waits.event_hold = HOLD;
    let services = DeviceServices::new(environment);
    let (signals, reported) = mpsc::channel(64);
    let watcher = tokio::spawn(async move { services.watch_events(signals).await });
    Machine {
        _temp: temp,
        bus,
        reported,
        watcher,
    }
}

impl Machine {
    async fn next(&mut self) -> DeviceSignal {
        tokio::time::timeout(Duration::from_secs(20), self.reported.recv())
            .await
            .expect("the watcher reports within 20 s")
            .expect("the watcher runs")
    }

    async fn event(&mut self) -> DeviceEvent {
        match self.next().await {
            DeviceSignal::Event(event) => event,
            other => panic!("expected an event, got {other:?}"),
        }
    }

    /// Nothing is reported for `time`.
    async fn quiet(&mut self, time: Duration) {
        if let Ok(reported) = tokio::time::timeout(time, self.reported.recv()).await {
            panic!("expected nothing, got {reported:?}");
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

fn condition(condition: DeviceCondition, holds: bool) -> DeviceSignal {
    DeviceSignal::Condition { condition, holds }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_system_bus_has_no_device_events() {
    let temp = TestTempDir::new("device-events-no-bus");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));
    let (signals, mut reported) = mpsc::channel(4);

    services.watch_events(signals).await;

    assert_eq!(reported.recv().await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bus_without_device_services_reports_nothing_until_one_starts() {
    let mut machine = machine();
    machine.quiet(Duration::from_secs(1)).await;

    let upower = UPowerWorld::charging_at(60.0);
    upower.set(DISCHARGING, 9.0, LEVEL_LOW);
    let _service = upower.serve(&machine.bus).await;

    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::BatteryLow, true),
        "what is so when a service is first read is a condition, not an event"
    );
    machine.quiet(HOLD * 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_low_battery_is_an_event_and_a_condition_and_a_full_one_is_an_event() {
    let mut machine = machine();
    let upower = UPowerWorld::charging_at(60.0);
    let service = upower.serve(&machine.bus).await;
    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::BatteryLow, false)
    );

    upower.set(DISCHARGING, 14.0, LEVEL_LOW);
    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![("WarningLevel", Value::from(LEVEL_LOW))],
    )
    .await;
    assert_eq!(
        machine.event().await,
        DeviceEvent::BatteryLow { percent: 14 }
    );
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::BatteryLow, true)
    );

    upower.set(CHARGING, 15.0, LEVEL_NONE);
    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![
            ("State", Value::from(CHARGING)),
            ("WarningLevel", Value::from(LEVEL_NONE)),
        ],
    )
    .await;
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::BatteryLow, false),
        "a battery that is no longer low ends the condition and is no event"
    );

    upower.set(FULLY_CHARGED, 100.0, LEVEL_NONE);
    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![("State", Value::from(FULLY_CHARGED))],
    )
    .await;
    assert_eq!(machine.event().await, DeviceEvent::BatteryFull);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_battery_is_read_when_upower_says_it_changed_and_never_on_a_timer() {
    let mut machine = machine();
    let upower = UPowerWorld::charging_at(60.0);
    let service = upower.serve(&machine.bus).await;
    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::BatteryLow, false)
    );
    assert_eq!(upower.reads.load(Ordering::SeqCst), 1);

    // The charge moves every few minutes on a phone: it is not what the events follow.
    upower.set(CHARGING, 61.0, LEVEL_NONE);
    properties_changed(
        &service,
        DISPLAY_DEVICE,
        UPOWER_DEVICE,
        vec![("Percentage", Value::from(61.0))],
    )
    .await;
    machine.quiet(Duration::from_secs(2)).await;

    assert_eq!(upower.reads.load(Ordering::SeqCst), 1);
}

/// Battery saving on a machine whose watcher runs, with the file its own services read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battery_saving_asks_at_twenty_percent_and_ends_at_eighty_on_the_charger() {
    let temp = TestTempDir::new("device-battery-saving");
    let bus = PrivateBus::start(temp.path(), "system");
    let upower = UPowerWorld::charging_at(60.0);
    upower.set(DISCHARGING, 60.0, LEVEL_NONE);
    let service = upower.serve(&bus).await;
    let mode = temp.path().join("battery-mode");
    let mut environment = bus.environment(temp.path());
    environment.waits.event_hold = Duration::from_millis(200);
    environment.battery_mode_path = Some(mode.clone());
    let services = Arc::new(DeviceServices::new(environment));
    let mut question = services.battery_question();
    let (signals, mut reported) = mpsc::channel(64);
    let watcher = tokio::spawn({
        let services = services.clone();
        async move { services.watch_events(signals).await }
    });
    let ignored = tokio::spawn(async move { while reported.recv().await.is_some() {} });
    let charge = |state: u32, percent: f64| {
        upower.set(state, percent, LEVEL_NONE);
        let service = &service;
        async move {
            let changed = vec![
                ("State", Value::from(state)),
                ("Percentage", Value::from(percent)),
            ];
            properties_changed(service, DISPLAY_DEVICE, UPOWER_DEVICE, changed).await;
        }
    };
    let told = || std::fs::read_to_string(&mode).unwrap();
    macro_rules! asks {
        ($expected:expr) => {
            tokio::time::timeout(
                Duration::from_secs(20),
                question.wait_for(|asks| *asks == Some($expected)),
            )
            .await
            .expect("the question changes within 20 s")
            .unwrap()
        };
    }
    asks!(BatteryQuestion::No);
    assert_eq!(told(), "normal\n");

    // Only the charge moves, as while a phone lies on the table.
    upower.set(DISCHARGING, 19.6, LEVEL_NONE);
    let moved = vec![("Percentage", Value::from(19.6))];
    properties_changed(&service, DISPLAY_DEVICE, UPOWER_DEVICE, moved).await;
    asks!(BatteryQuestion::At { percent: 20 });

    let turn_on = crate::local::PowerCommand::SetBatterySaving { enabled: true };
    services
        .handle(DeviceCommand::Power(turn_on))
        .await
        .unwrap();
    asks!(BatteryQuestion::No);
    assert_eq!(told(), "saving\n");

    charge(CHARGING, 80.0).await;
    for _ in 0..1000 {
        if !services.battery_saving_on().await && told() == "normal\n" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!services.battery_saving_on().await);
    assert_eq!(told(), "normal\n");
    watcher.abort();
    ignored.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sim_that_waits_for_its_pin_is_a_condition_until_it_is_unlocked() {
    let mut machine = machine();
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_SIM_PIN, None);
    let service = modems
        .serve(&machine.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;
    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, true)
    );

    // The PIN is entered: the modem unlocks, comes up and registers.
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    properties_changed(
        &service,
        MODEM_PATH,
        MODEM_INTERFACE,
        vec![("UnlockRequired", Value::from(LOCK_NONE))],
    )
    .await;
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, false)
    );
    assert_eq!(machine.event().await, DeviceEvent::SimReady);
    assert_eq!(machine.event().await, DeviceEvent::MobileNetworkRegained);

    modem(&modems, LOCK_NONE, Some(SEARCHING));
    properties_changed(
        &service,
        MODEM_PATH,
        MODEM_3GPP_INTERFACE,
        vec![("RegistrationState", Value::from(SEARCHING))],
    )
    .await;
    assert_eq!(machine.event().await, DeviceEvent::MobileNetworkLost);

    // The SIM is taken out.
    modems.set(
        MODEM_PATH,
        MODEM_INTERFACE,
        vec![
            ("Sim", owned(object("/"))),
            ("UnlockRequired", owned(LOCK_NONE)),
        ],
    );
    properties_changed(
        &service,
        MODEM_PATH,
        MODEM_INTERFACE,
        vec![("Sim", object("/"))],
    )
    .await;
    assert_eq!(machine.event().await, DeviceEvent::SimMissing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pin_locked_sim_that_appears_later_is_an_event_and_a_condition() {
    let mut machine = machine();
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    let service = modems
        .serve(&machine.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;
    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, false)
    );

    // The modem restarts and comes back with its SIM locked.
    modems.remove(MODEM_PATH);
    modem(&modems, LOCK_SIM_PIN, None);
    properties_changed(
        &service,
        MODEM_PATH,
        MODEM_INTERFACE,
        vec![("UnlockRequired", Value::from(LOCK_SIM_PIN))],
    )
    .await;

    assert_eq!(machine.event().await, DeviceEvent::SimPinRequired);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, true)
    );
    assert_eq!(machine.event().await, DeviceEvent::MobileNetworkLost);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connectivity_that_drops_and_returns_at_once_is_no_event_and_a_lasting_loss_is_one() {
    let mut machine = machine();
    let network = NetworkWorld::online();
    let service = network.serve(&machine.bus).await;
    assert_eq!(machine.next().await, DeviceSignal::Present);

    network
        .change(&service, CONNECTIVITY_NONE, STATE_DISCONNECTED)
        .await;
    tokio::time::sleep(HOLD / 4).await;
    network
        .change(&service, CONNECTIVITY_FULL, STATE_CONNECTED_GLOBAL)
        .await;
    machine.quiet(HOLD * 3).await;

    let lost = std::time::Instant::now();
    network
        .change(&service, CONNECTIVITY_NONE, STATE_DISCONNECTED)
        .await;
    assert_eq!(machine.event().await, DeviceEvent::ConnectivityLost);
    assert!(
        lost.elapsed() >= HOLD,
        "the loss counts once it has held, took {:?}",
        lost.elapsed()
    );

    network
        .change(&service, CONNECTIVITY_FULL, STATE_CONNECTED_GLOBAL)
        .await;
    assert_eq!(machine.event().await, DeviceEvent::ConnectivityRegained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bluetooth_device_that_connects_and_disconnects_is_named_in_both_events() {
    let mut machine = machine();
    let bluez = ObjectsWorld::default();
    headset(&bluez, false);
    let service = bluez.serve(&machine.bus, BLUEZ, "/").await;
    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(bluez.reads.load(Ordering::SeqCst), 1);

    // A scan reports signal strengths all the time: not what the events follow.
    properties_changed(
        &service,
        HEADSET_PATH,
        BLUEZ_DEVICE,
        vec![("RSSI", Value::from(-61i16))],
    )
    .await;
    machine.quiet(Duration::from_secs(1)).await;
    assert_eq!(bluez.reads.load(Ordering::SeqCst), 1);

    headset(&bluez, true);
    properties_changed(
        &service,
        HEADSET_PATH,
        BLUEZ_DEVICE,
        vec![("Connected", Value::from(true))],
    )
    .await;
    assert_eq!(
        machine.event().await,
        DeviceEvent::BluetoothConnected {
            name: "WH-1000XM4".into()
        }
    );

    headset(&bluez, false);
    properties_changed(
        &service,
        HEADSET_PATH,
        BLUEZ_DEVICE,
        vec![("Connected", Value::from(false))],
    )
    .await;
    assert_eq!(
        machine.event().await,
        DeviceEvent::BluetoothDisconnected {
            name: "WH-1000XM4".into()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_that_restarts_is_read_again_and_only_a_real_change_is_an_event() {
    let mut machine = machine();
    let network = NetworkWorld::online();
    let service = network.serve(&machine.bus).await;
    assert_eq!(machine.next().await, DeviceSignal::Present);

    // NetworkManager restarts and reaches what it reached before.
    service.release_name(NETWORK_MANAGER).await.unwrap();
    service.request_name(NETWORK_MANAGER).await.unwrap();
    machine.quiet(HOLD * 3).await;

    // It restarts again and comes back without a connection, saying nothing about the change.
    service.release_name(NETWORK_MANAGER).await.unwrap();
    *network.0.lock().unwrap() = (CONNECTIVITY_NONE, STATE_DISCONNECTED);
    service.request_name(NETWORK_MANAGER).await.unwrap();
    assert_eq!(machine.event().await, DeviceEvent::ConnectivityLost);

    // And is followed as before.
    network
        .change(&service, CONNECTIVITY_FULL, STATE_CONNECTED_GLOBAL)
        .await;
    assert_eq!(machine.event().await, DeviceEvent::ConnectivityRegained);
}

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

fn clone_settings(settings: &SettingsMap) -> SettingsMap {
    settings
        .iter()
        .map(|(section, entries)| {
            let entries = entries
                .iter()
                .map(|(key, value)| (key.clone(), value.try_clone().unwrap()))
                .collect();
            (section.clone(), entries)
        })
        .collect()
}

const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_MODEM_DEVICE_PATH: &str = "/org/freedesktop/NetworkManager/Devices/4";

/// NetworkManager stand-in with Settings and an optional modem device, for proving that
/// the watcher creates the default mobile connection once NetworkManager takes up the modem.
#[derive(Clone, Default)]
struct MobileNetworkWorld {
    modem_exposed: Arc<AtomicBool>,
    online_reads: Arc<AtomicU32>,
    online_read_notify: Arc<Notify>,
    added: Arc<Mutex<Vec<SettingsMap>>>,
    added_notify: Arc<Notify>,
    saved_paths: Arc<Mutex<Vec<OwnedObjectPath>>>,
}

impl MobileNetworkWorld {
    fn new(modem_exposed: bool) -> Self {
        Self {
            modem_exposed: Arc::new(AtomicBool::new(modem_exposed)),
            ..Self::default()
        }
    }

    async fn serve(&self, bus: &PrivateBus) -> Connection {
        zbus::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at(NETWORK_MANAGER_PATH, MobileNetworkManager(self.clone()))
            .unwrap()
            .serve_at(NM_SETTINGS_PATH, MobileNetworkSettings(self.clone()))
            .unwrap()
            .serve_at(NM_MODEM_DEVICE_PATH, MobileModemDevice)
            .unwrap()
            .name(NETWORK_MANAGER)
            .unwrap()
            .build()
            .await
            .unwrap()
    }

    async fn wait_online_read(&self) {
        let notified = self.online_read_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.online_reads.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::timeout(Duration::from_secs(10), notified)
            .await
            .expect("the watcher reads NetworkManager within 10 s");
    }

    async fn wait_added(&self) -> SettingsMap {
        let notified = self.added_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(first) = self.added.lock().unwrap().first() {
            return clone_settings(first);
        }
        tokio::time::timeout(Duration::from_secs(5), notified)
            .await
            .expect("the watcher creates the default mobile connection within 5 s");
        clone_settings(self.added.lock().unwrap().first().unwrap())
    }

    fn added_count(&self) -> usize {
        self.added.lock().unwrap().len()
    }

    async fn expose_modem_via_device_added(&self, service: &Connection) {
        self.modem_exposed.store(true, Ordering::SeqCst);
        let device = ObjectPath::from_static_str_unchecked(NM_MODEM_DEVICE_PATH);
        service
            .emit_signal(
                None::<&str>,
                NETWORK_MANAGER_PATH,
                NETWORK_MANAGER,
                "DeviceAdded",
                &(device,),
            )
            .await
            .unwrap();
    }

    async fn expose_modem_via_devices_property(&self, service: &Connection) {
        self.modem_exposed.store(true, Ordering::SeqCst);
        let devices = vec![ObjectPath::from_static_str_unchecked(NM_MODEM_DEVICE_PATH)];
        properties_changed(
            service,
            NETWORK_MANAGER_PATH,
            NETWORK_MANAGER,
            vec![("Devices", Value::from(devices))],
        )
        .await;
    }
}

struct MobileNetworkManager(MobileNetworkWorld);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl MobileNetworkManager {
    #[zbus(property)]
    fn connectivity(&self) -> u32 {
        self.0.online_reads.fetch_add(1, Ordering::SeqCst);
        self.0.online_read_notify.notify_waiters();
        CONNECTIVITY_FULL
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        STATE_CONNECTED_GLOBAL
    }

    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        if self.0.modem_exposed.load(Ordering::SeqCst) {
            vec![OwnedObjectPath::from(
                ObjectPath::from_static_str_unchecked(NM_MODEM_DEVICE_PATH),
            )]
        } else {
            Vec::new()
        }
    }
}

struct MobileModemDevice;

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl MobileModemDevice {
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        // NM_DEVICE_TYPE_MODEM.
        8
    }

    #[zbus(property)]
    fn udi(&self) -> String {
        MODEM_PATH.to_owned()
    }

    #[zbus(property)]
    fn interface(&self) -> String {
        "cdc-wdm0".to_owned()
    }
}

struct SavedMobileConnection(SettingsMap);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl SavedMobileConnection {
    fn get_settings(&self) -> SettingsMap {
        clone_settings(&self.0)
    }
}

struct MobileNetworkSettings(MobileNetworkWorld);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl MobileNetworkSettings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        self.0.saved_paths.lock().unwrap().clone()
    }

    async fn add_connection(
        &self,
        #[zbus(object_server)] server: &zbus::ObjectServer,
        connection: SettingsMap,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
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
        let (index, cloned) = {
            let mut added = self.0.added.lock().unwrap();
            let index = added.len() + 1;
            let cloned = clone_settings(&connection);
            added.push(connection);
            (index, cloned)
        };
        let path = OwnedObjectPath::try_from(format!("{NM_SETTINGS_PATH}/{index}")).unwrap();
        server
            .at(path.as_str(), SavedMobileConnection(cloned))
            .await
            .unwrap();
        self.0.saved_paths.lock().unwrap().push(path.clone());
        self.0.added_notify.notify_waiters();
        Ok(path)
    }
}

fn assert_default_mobile_connection(settings: &SettingsMap) {
    let text = |section: &str, key: &str| {
        String::try_from(settings[section][key].try_clone().unwrap()).unwrap()
    };
    let flag = |section: &str, key: &str| {
        bool::try_from(settings[section][key].try_clone().unwrap()).unwrap()
    };
    assert_eq!(text("connection", "type"), "gsm");
    assert_eq!(text("connection", "id"), "Mobile data");
    assert!(flag("connection", "autoconnect"));
    assert!(flag("gsm", "auto-config"));
    assert!(flag("gsm", "home-only"));
    for section in ["ipv4", "ipv6"] {
        assert_eq!(text(section, "method"), "auto");
        assert_eq!(
            i64::try_from(settings[section]["route-metric"].try_clone().unwrap()).unwrap(),
            1100
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ready_sim_gets_its_default_mobile_connection_when_network_manager_adds_the_modem_device()
{
    let mut machine = machine();
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    let _mm = modems
        .serve(&machine.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;
    let network = MobileNetworkWorld::new(false);
    let nm = network.serve(&machine.bus).await;

    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, false)
    );
    network.wait_online_read().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        network.added_count(),
        0,
        "no connection is saved before NetworkManager exposes the modem device"
    );

    // ModemManager stays quiet; only NetworkManager announces the new modem device.
    network.expose_modem_via_device_added(&nm).await;
    let saved = network.wait_added().await;
    assert_default_mobile_connection(&saved);

    // Subsequent NetworkManager signals must not create a duplicate connection.
    network.expose_modem_via_device_added(&nm).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(network.added_count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ready_sim_gets_its_default_mobile_connection_when_network_manager_lists_the_modem_device(
) {
    let mut machine = machine();
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    let _mm = modems
        .serve(&machine.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;
    let network = MobileNetworkWorld::new(false);
    let nm = network.serve(&machine.bus).await;

    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, false)
    );
    network.wait_online_read().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(network.added_count(), 0);

    // ModemManager stays quiet; NetworkManager updates its Devices property.
    network.expose_modem_via_devices_property(&nm).await;
    let saved = network.wait_added().await;
    assert_default_mobile_connection(&saved);
    assert_eq!(network.added_count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ready_sim_gets_its_default_mobile_connection_when_network_manager_starts_later() {
    let mut machine = machine();
    let modems = ObjectsWorld::default();
    modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
    let _mm = modems
        .serve(&machine.bus, MODEM_MANAGER, MODEM_MANAGER_PATH)
        .await;

    assert_eq!(machine.next().await, DeviceSignal::Present);
    assert_eq!(
        machine.next().await,
        condition(DeviceCondition::SimPinRequired, false)
    );

    // NetworkManager comes up later with the modem device ready; ModemManager emits nothing more.
    let network = MobileNetworkWorld::new(true);
    let _nm = network.serve(&machine.bus).await;
    let saved = network.wait_added().await;
    assert_default_mobile_connection(&saved);
    assert_eq!(network.added_count(), 1);
}
