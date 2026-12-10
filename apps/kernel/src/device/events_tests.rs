//! Device events against stand-ins for UPower, ModemManager, NetworkManager and BlueZ on a
//! private bus: each serves what the watcher reads under the real names, paths and interfaces,
//! and says its changes with the real signals.
use super::test_bus::PrivateBus;
use super::*;
use crate::test_support::TestTempDir;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use zbus::zvariant::{ObjectPath, Value};

/// Short enough for a test, long enough that two signals sent one after the other fall in it.
const HOLD: Duration = Duration::from_secs(1);

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
const NETWORK_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
const MODEM_MANAGER: &str = "org.freedesktop.ModemManager1";
const MODEM_MANAGER_PATH: &str = "/org/freedesktop/ModemManager1";
const MODEM_PATH: &str = "/org/freedesktop/ModemManager1/Modem/0";
const MODEM_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
const BLUEZ: &str = "org.bluez";
const ADAPTER_PATH: &str = "/org/bluez/hci0";
const HEADSET_PATH: &str = "/org/bluez/hci0/dev_AC_80_0A_11_22_33";
const HEADSET_ADDRESS: &str = "AC:80:0A:11:22:33";
const BLUEZ_DEVICE: &str = "org.bluez.Device1";

// UpDeviceState and UpDeviceLevel.
const CHARGING: u32 = 1;
const DISCHARGING: u32 = 2;
const FULLY_CHARGED: u32 = 4;
const LEVEL_NONE: u32 = 1;
const LEVEL_LOW: u32 = 3;
// NMConnectivityState and NMState.
const CONNECTIVITY_NONE: u32 = 1;
const CONNECTIVITY_FULL: u32 = 4;
const STATE_DISCONNECTED: u32 = 20;
const STATE_CONNECTED_GLOBAL: u32 = 70;
// MMModemLock and MMModem3gppRegistrationState.
const LOCK_NONE: u32 = 1;
const LOCK_SIM_PIN: u32 = 2;
const REGISTERED_HOME: u32 = 1;
const SEARCHING: u32 = 2;

fn owned(value: impl Into<Value<'static>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).unwrap()
}

fn object(path: &'static str) -> Value<'static> {
    Value::from(ObjectPath::from_static_str_unchecked(path))
}

/// Says a change the way every one of these services does.
async fn properties_changed(
    service: &Connection,
    path: &str,
    interface: &str,
    changed: Vec<(&str, Value<'static>)>,
) {
    let changed: HashMap<&str, Value<'static>> = changed.into_iter().collect();
    service
        .emit_signal(
            None::<&str>,
            path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(interface, changed, Vec::<&str>::new()),
        )
        .await
        .unwrap();
}

#[derive(Clone)]
struct Battery {
    state: u32,
    percentage: f64,
    warning_level: u32,
}

/// UPower's display device with the battery's properties, counting how often they are read.
#[derive(Clone)]
struct UPowerWorld {
    battery: Arc<Mutex<Battery>>,
    reads: Arc<AtomicU32>,
}

impl UPowerWorld {
    fn charging_at(percentage: f64) -> Self {
        Self {
            battery: Arc::new(Mutex::new(Battery {
                state: CHARGING,
                percentage,
                warning_level: LEVEL_NONE,
            })),
            reads: Arc::default(),
        }
    }

    fn set(&self, state: u32, percentage: f64, warning_level: u32) {
        *self.battery.lock().unwrap() = Battery {
            state,
            percentage,
            warning_level,
        };
    }

    async fn serve(&self, bus: &PrivateBus) -> Connection {
        let service = bus.serve(UPOWER).await;
        let server = service.object_server();
        server
            .at("/org/freedesktop/UPower", UPowerRoot)
            .await
            .unwrap();
        server
            .at(DISPLAY_DEVICE, DisplayDevice(self.clone()))
            .await
            .unwrap();
        service
    }
}

struct UPowerRoot;

#[zbus::interface(name = "org.freedesktop.UPower")]
impl UPowerRoot {
    #[zbus(property)]
    fn on_battery(&self) -> bool {
        false
    }
}

struct DisplayDevice(UPowerWorld);

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl DisplayDevice {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        // UpDeviceKind battery.
        2
    }
    #[zbus(property)]
    fn is_present(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        self.0.battery.lock().unwrap().state
    }
    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.0.battery.lock().unwrap().percentage
    }
    #[zbus(property)]
    fn warning_level(&self) -> u32 {
        // Read once per reading of the battery.
        self.0.reads.fetch_add(1, Ordering::SeqCst);
        self.0.battery.lock().unwrap().warning_level
    }
}

/// NetworkManager's own object with what it reaches.
#[derive(Clone)]
struct NetworkWorld(Arc<Mutex<(u32, u32)>>);

impl NetworkWorld {
    fn online() -> Self {
        Self(Arc::new(Mutex::new((
            CONNECTIVITY_FULL,
            STATE_CONNECTED_GLOBAL,
        ))))
    }

    async fn serve(&self, bus: &PrivateBus) -> Connection {
        let service = bus.serve(NETWORK_MANAGER).await;
        service
            .object_server()
            .at(NETWORK_MANAGER_PATH, NetworkManager(self.clone()))
            .await
            .unwrap();
        service
    }

    /// Sets what NetworkManager reaches and says so.
    async fn change(&self, service: &Connection, connectivity: u32, state: u32) {
        *self.0.lock().unwrap() = (connectivity, state);
        properties_changed(
            service,
            NETWORK_MANAGER_PATH,
            NETWORK_MANAGER,
            vec![
                ("Connectivity", Value::from(connectivity)),
                ("State", Value::from(state)),
            ],
        )
        .await;
    }
}

struct NetworkManager(NetworkWorld);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl NetworkManager {
    #[zbus(property)]
    fn connectivity(&self) -> u32 {
        self.0 .0.lock().unwrap().0
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        self.0 .0.lock().unwrap().1
    }
}

type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// A service that lists its objects in one answer, as ModemManager and BlueZ do, counting how
/// often it is asked.
#[derive(Clone, Default)]
struct ObjectsWorld {
    objects: Arc<Mutex<Managed>>,
    reads: Arc<AtomicU32>,
}

impl ObjectsWorld {
    fn set(&self, path: &'static str, interface: &str, properties: Vec<(&str, OwnedValue)>) {
        self.objects
            .lock()
            .unwrap()
            .entry(OwnedObjectPath::from(
                ObjectPath::from_static_str_unchecked(path),
            ))
            .or_default()
            .insert(
                interface.to_owned(),
                properties
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            );
    }

    fn remove(&self, path: &'static str) {
        self.objects
            .lock()
            .unwrap()
            .retain(|known, _| known.as_str() != path);
    }

    async fn serve(&self, bus: &PrivateBus, name: &str, manager: &'static str) -> Connection {
        let service = bus.serve(name).await;
        service
            .object_server()
            .at(manager, ObjectManager(self.clone()))
            .await
            .unwrap();
        service
    }
}

struct ObjectManager(ObjectsWorld);

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl ObjectManager {
    fn get_managed_objects(&self) -> Managed {
        self.0.reads.fetch_add(1, Ordering::SeqCst);
        let objects = self.0.objects.lock().unwrap();
        objects
            .iter()
            .map(|(path, interfaces)| {
                let interfaces = interfaces
                    .iter()
                    .map(|(interface, properties)| {
                        let properties = properties
                            .iter()
                            .map(|(name, value)| (name.clone(), value.try_clone().unwrap()))
                            .collect();
                        (interface.clone(), properties)
                    })
                    .collect();
                (path.clone(), interfaces)
            })
            .collect()
    }
}

/// The phone's modem with a SIM in it, as ModemManager lists it.
fn modem(world: &ObjectsWorld, unlock_required: u32, registration: Option<u32>) {
    world.set(
        MODEM_PATH,
        MODEM_INTERFACE,
        vec![
            ("Sim", owned(object("/org/freedesktop/ModemManager1/SIM/0"))),
            ("UnlockRequired", owned(unlock_required)),
            ("StateFailedReason", owned(0u32)),
        ],
    );
    if let Some(registration) = registration {
        world.set(
            MODEM_PATH,
            MODEM_3GPP_INTERFACE,
            vec![("RegistrationState", owned(registration))],
        );
    }
}

/// The phone's adapter and one paired headset, as BlueZ lists them.
fn headset(world: &ObjectsWorld, connected: bool) {
    world.set(
        ADAPTER_PATH,
        "org.bluez.Adapter1",
        vec![("Powered", owned(true))],
    );
    world.set(
        HEADSET_PATH,
        BLUEZ_DEVICE,
        vec![
            ("Adapter", owned(object(ADAPTER_PATH))),
            ("Address", owned(HEADSET_ADDRESS)),
            ("Alias", owned("WH-1000XM4")),
            ("Name", owned("WH-1000XM4")),
            ("Paired", owned(true)),
            ("Connected", owned(connected)),
        ],
    );
}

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
