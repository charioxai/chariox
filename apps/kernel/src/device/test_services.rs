//! Stand-ins for UPower, ModemManager, NetworkManager and BlueZ on a private bus: each serves
//! what the device services read under the real names, paths and interfaces, and says its
//! changes with the real signals.
use super::test_bus::PrivateBus;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

pub(crate) const UPOWER: &str = "org.freedesktop.UPower";
pub(crate) const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
pub(crate) const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
pub(crate) const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
pub(crate) const NETWORK_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
const NETWORK_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub(crate) const MODEM_MANAGER: &str = "org.freedesktop.ModemManager1";
pub(crate) const MODEM_MANAGER_PATH: &str = "/org/freedesktop/ModemManager1";
pub(crate) const MODEM_PATH: &str = "/org/freedesktop/ModemManager1/Modem/0";
pub(crate) const MODEM_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem";
pub(crate) const MESSAGING_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
pub(crate) const MODEM_3GPP_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
pub(crate) const BLUEZ: &str = "org.bluez";
pub(crate) const ADAPTER_PATH: &str = "/org/bluez/hci0";
pub(crate) const HEADSET_PATH: &str = "/org/bluez/hci0/dev_AC_80_0A_11_22_33";
pub(crate) const HEADSET_ADDRESS: &str = "AC:80:0A:11:22:33";
pub(crate) const BLUEZ_DEVICE: &str = "org.bluez.Device1";

// UpDeviceState and UpDeviceLevel.
pub(crate) const CHARGING: u32 = 1;
pub(crate) const DISCHARGING: u32 = 2;
pub(crate) const FULLY_CHARGED: u32 = 4;
pub(crate) const LEVEL_NONE: u32 = 1;
pub(crate) const LEVEL_LOW: u32 = 3;
// NMConnectivityState and NMState.
pub(crate) const CONNECTIVITY_NONE: u32 = 1;
pub(crate) const CONNECTIVITY_FULL: u32 = 4;
pub(crate) const STATE_DISCONNECTED: u32 = 20;
pub(crate) const STATE_CONNECTED_GLOBAL: u32 = 70;
// MMModemLock and MMModem3gppRegistrationState.
pub(crate) const LOCK_NONE: u32 = 1;
pub(crate) const LOCK_SIM_PIN: u32 = 2;
pub(crate) const REGISTERED_HOME: u32 = 1;
pub(crate) const SEARCHING: u32 = 2;

pub(crate) fn owned(value: impl Into<Value<'static>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).unwrap()
}

pub(crate) fn object(path: &'static str) -> Value<'static> {
    Value::from(ObjectPath::from_static_str_unchecked(path))
}

/// Says a change the way every one of these services does.
pub(crate) async fn properties_changed(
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
pub(crate) struct Battery {
    state: u32,
    percentage: f64,
    warning_level: u32,
}

/// UPower's display device with the battery's properties, counting how often they are read.
#[derive(Clone)]
pub(crate) struct UPowerWorld {
    battery: Arc<Mutex<Battery>>,
    pub(crate) reads: Arc<AtomicU32>,
}

impl UPowerWorld {
    pub(crate) fn charging_at(percentage: f64) -> Self {
        Self {
            battery: Arc::new(Mutex::new(Battery {
                state: CHARGING,
                percentage,
                warning_level: LEVEL_NONE,
            })),
            reads: Arc::default(),
        }
    }

    pub(crate) fn set(&self, state: u32, percentage: f64, warning_level: u32) {
        *self.battery.lock().unwrap() = Battery {
            state,
            percentage,
            warning_level,
        };
    }

    pub(crate) async fn serve(&self, bus: &PrivateBus) -> Connection {
        let service = bus.connect().await;
        let server = service.object_server();
        server
            .at("/org/freedesktop/UPower", UPowerRoot)
            .await
            .unwrap();
        server
            .at(DISPLAY_DEVICE, DisplayDevice(self.clone()))
            .await
            .unwrap();
        service.request_name(UPOWER).await.unwrap();
        service
    }
}

pub(crate) struct UPowerRoot;

#[zbus::interface(name = "org.freedesktop.UPower")]
impl UPowerRoot {
    #[zbus(property)]
    fn on_battery(&self) -> bool {
        false
    }
}

pub(crate) struct DisplayDevice(UPowerWorld);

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
pub(crate) struct NetworkWorld(pub(crate) Arc<Mutex<(u32, u32)>>);

impl NetworkWorld {
    pub(crate) fn online() -> Self {
        Self(Arc::new(Mutex::new((
            CONNECTIVITY_FULL,
            STATE_CONNECTED_GLOBAL,
        ))))
    }

    pub(crate) async fn serve(&self, bus: &PrivateBus) -> Connection {
        let service = bus.connect().await;
        service
            .object_server()
            .at(NETWORK_MANAGER_PATH, NetworkManager(self.clone()))
            .await
            .unwrap();
        service.request_name(NETWORK_MANAGER).await.unwrap();
        service
    }

    /// Sets what NetworkManager reaches and says so.
    pub(crate) async fn change(&self, service: &Connection, connectivity: u32, state: u32) {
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

pub(crate) struct NetworkManager(NetworkWorld);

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

/// NetworkManager as on a phone whose modem it has not taken up: mobile data is on, and it has
/// neither a device nor a saved connection.
pub(crate) async fn network_without_modem(bus: &PrivateBus) -> Connection {
    let service = bus.connect().await;
    let server = service.object_server();
    server
        .at(NETWORK_MANAGER_PATH, NetworkWithoutModem)
        .await
        .unwrap();
    server
        .at(NETWORK_SETTINGS_PATH, NoSavedConnections)
        .await
        .unwrap();
    service.request_name(NETWORK_MANAGER).await.unwrap();
    service
}

struct NetworkWithoutModem;

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl NetworkWithoutModem {
    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        true
    }
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }
}

struct NoSavedConnections;

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl NoSavedConnections {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }
}

pub(crate) type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// A service that lists its objects in one answer, as ModemManager and BlueZ do, counting how
/// often it is asked.
#[derive(Clone, Default)]
pub(crate) struct ObjectsWorld {
    objects: Arc<Mutex<Managed>>,
    pub(crate) reads: Arc<AtomicU32>,
    /// Busy: a question gets no answer.
    pub(crate) silent: Arc<AtomicBool>,
    /// Stuck: a question stays open until this ends.
    pub(crate) stuck: Arc<AtomicBool>,
}

impl ObjectsWorld {
    pub(crate) fn set(
        &self,
        path: &'static str,
        interface: &str,
        properties: Vec<(&str, OwnedValue)>,
    ) {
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

    pub(crate) fn remove(&self, path: &'static str) {
        self.objects
            .lock()
            .unwrap()
            .retain(|known, _| known.as_str() != path);
    }

    pub(crate) async fn serve(
        &self,
        bus: &PrivateBus,
        name: &str,
        manager: &'static str,
    ) -> Connection {
        let service = bus.connect().await;
        service
            .object_server()
            .at(manager, ObjectManager(self.clone()))
            .await
            .unwrap();
        service.request_name(name).await.unwrap();
        service
    }
}

pub(crate) struct ObjectManager(ObjectsWorld);

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl ObjectManager {
    async fn get_managed_objects(&self) -> zbus::fdo::Result<Managed> {
        self.0.reads.fetch_add(1, Ordering::SeqCst);
        while self.0.stuck.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if self.0.silent.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::NoReply("busy starting".into()));
        }
        let objects = self.0.objects.lock().unwrap();
        Ok(objects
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
            .collect())
    }
}

/// The phone's modem with a SIM in it, as ModemManager lists it.
pub(crate) fn modem(world: &ObjectsWorld, unlock_required: u32, registration: Option<u32>) {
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

/// ModemManager lists the modem's `interface` from now on and says so.
pub(crate) async fn modem_gains(world: &ObjectsWorld, service: &Connection, interface: &str) {
    world
        .objects
        .lock()
        .unwrap()
        .entry(OwnedObjectPath::from(
            ObjectPath::from_static_str_unchecked(MODEM_PATH),
        ))
        .or_default()
        .entry(interface.to_owned())
        .or_default();
    let added: HashMap<&str, HashMap<&str, Value<'_>>> =
        HashMap::from([(interface, HashMap::new())]);
    let modem = ObjectPath::from_static_str_unchecked(MODEM_PATH);
    service
        .emit_signal(
            None::<&str>,
            MODEM_MANAGER_PATH,
            "org.freedesktop.DBus.ObjectManager",
            "InterfacesAdded",
            &(modem, added),
        )
        .await
        .unwrap();
}

/// The modem leaves with all its interfaces, and ModemManager says so.
pub(crate) async fn modem_leaves(world: &ObjectsWorld, service: &Connection) {
    world.remove(MODEM_PATH);
    let modem = ObjectPath::from_static_str_unchecked(MODEM_PATH);
    service
        .emit_signal(
            None::<&str>,
            MODEM_MANAGER_PATH,
            "org.freedesktop.DBus.ObjectManager",
            "InterfacesRemoved",
            &(modem, vec![MODEM_INTERFACE, MESSAGING_INTERFACE]),
        )
        .await
        .unwrap();
}

/// The modem's texts: like ModemManager, it refuses to list them until the modem is enabled.
#[derive(Clone, Default)]
pub(crate) struct ModemTexts {
    enabled: Arc<AtomicBool>,
    /// A modem that crashed before it deleted a text still has it.
    pub(crate) keeps: Arc<AtomicBool>,
    texts: Arc<Mutex<Vec<OwnedObjectPath>>>,
}

impl ModemTexts {
    pub(crate) async fn serve(&self, service: &Connection) {
        let objects = service.object_server();
        objects.at(MODEM_PATH, self.clone()).await.unwrap();
    }

    pub(crate) async fn enable(&self, service: &Connection) {
        self.enabled.store(true, Ordering::SeqCst);
        // From disabled (3) to enabled (6), at nobody's request.
        service
            .emit_signal(
                None::<&str>,
                MODEM_PATH,
                MODEM_INTERFACE,
                "StateChanged",
                &(3i32, 6i32, 0u32),
            )
            .await
            .unwrap();
    }

    /// The modem has one text more under `path`, sent at `minute`. Nobody is told.
    pub(crate) async fn stores(
        &self,
        service: &Connection,
        path: &'static str,
        text: &'static str,
        minute: u8,
    ) {
        let object = ReceivedText { text, minute };
        service.object_server().at(path, object).await.unwrap();
        let path = ObjectPath::from_static_str_unchecked(path);
        self.texts.lock().unwrap().push(path.into());
    }

    /// The network delivers a text now.
    pub(crate) async fn receives(
        &self,
        service: &Connection,
        path: &'static str,
        text: &'static str,
        minute: u8,
    ) {
        self.stores(service, path, text, minute).await;
        let path = ObjectPath::from_static_str_unchecked(path);
        service
            .emit_signal(
                None::<&str>,
                MODEM_PATH,
                MESSAGING_INTERFACE,
                "Added",
                &(path, true),
            )
            .await
            .unwrap();
    }
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Messaging")]
impl ModemTexts {
    fn list(&self) -> zbus::fdo::Result<Vec<OwnedObjectPath>> {
        if !self.enabled.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("not enabled yet".into()));
        }
        Ok(self.texts.lock().unwrap().clone())
    }

    fn delete(&self, path: ObjectPath<'_>) {
        if !self.keeps.load(Ordering::SeqCst) {
            let mut texts = self.texts.lock().unwrap();
            texts.retain(|known| known.as_str() != path.as_str());
        }
    }
}

struct ReceivedText {
    text: &'static str,
    minute: u8,
}

#[zbus::interface(name = "org.freedesktop.ModemManager1.Sms")]
impl ReceivedText {
    #[zbus(property)]
    fn state(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn number(&self) -> &str {
        "Carrier"
    }
    #[zbus(property)]
    fn text(&self) -> &str {
        self.text
    }
    /// ModemManager writes an offset of whole hours without its minutes.
    #[zbus(property)]
    fn timestamp(&self) -> String {
        format!("2026-12-23T12:{:02}:00+01", self.minute)
    }
}

/// The phone's adapter and one paired headset, as BlueZ lists them.
pub(crate) fn headset(world: &ObjectsWorld, connected: bool) {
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
