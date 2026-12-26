// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Bluetooth against a BlueZ stand-in served on a private D-Bus with BlueZ's own object paths,
//! interfaces and property names, listed through an object manager at `/` like BlueZ's.
use super::test_bus::PrivateBus;
use super::*;
#[cfg(test)]
use crate::device::{PairingAnswer, PairingAsk, PairingAsker, PairingQuestion};
#[cfg(test)]
use crate::local::{
    BluetoothCommand, BluetoothDevice, BluetoothDeviceKind as Kind, BluetoothState,
};
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use zbus::message::Header;
use zbus::zvariant::OwnedObjectPath;

#[derive(Default)]
struct Calls {
    /// What reached BlueZ, in order: `"<Member> <object path>"`, or `"Powered <bool>"`.
    log: Vec<String>,
    /// The bus client behind each StartDiscovery and StopDiscovery.
    scanners: Vec<String>,
    /// StartDiscovery never answers.
    scans_hang: bool,
    /// The agent each bus client registered.
    agents: HashMap<String, OwnedObjectPath>,
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Calls>>);

impl Recorder {
    fn log(&self, entry: String) {
        self.0.lock().unwrap().log.push(entry);
    }

    fn scanner(&self, header: &Header<'_>) -> String {
        let sender = header
            .sender()
            .map(|name| name.to_string())
            .unwrap_or_default();
        self.0.lock().unwrap().scanners.push(sender.clone());
        sender
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum BluezError {
    #[zbus(error)]
    ZBus(zbus::Error),
    AuthenticationFailed(String),
    AuthenticationCanceled(String),
    ConnectionAttemptFailed(String),
    Failed(String),
    Busy(String),
    AuthenticationRejected(String),
}

/// How the devices answer a pairing or a connection.
#[derive(Clone, Copy, PartialEq)]
enum Link {
    Works,
    /// The device refuses the pairing or the codes do not match.
    #[cfg(test)]
    RefusesPairing,
    /// Nobody confirms the pairing on the phone shell's prompt.
    #[cfg(test)]
    Unconfirmed,
    /// The device is off or out of range.
    Unreachable,
    /// Both screens show a code the person compares (numeric comparison). BlueZ gives up on an
    /// unanswered question and cancels it.
    Compare,
    /// The device shows a code the person types on the phone.
    EnterCode,
    /// The phone shows a code the person types on the device, which types it after a moment.
    #[cfg(test)]
    TypeOnDevice,
    /// The same with a PIN code shown as text (DisplayPinCode).
    #[cfg(test)]
    TypePinOnDevice,
    /// BlueZ asks RequestAuthorization for the device being paired.
    #[cfg(test)]
    Authorize,
    /// BlueZ asks RequestAuthorization for a different device than the one being paired.
    #[cfg(test)]
    AuthorizeForeign,
}

/// The code BlueZ hands the agent; shown with its leading zeros.
const PASSKEY: u32 = 4321;
const AGENT1: &str = "org.bluez.Agent1";

/// BlueZ's agent manager at `/org/bluez`, keeping each client's agent as BlueZ does.
struct AgentManager {
    calls: Recorder,
}

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl AgentManager {
    fn register_agent(
        &self,
        agent: OwnedObjectPath,
        capability: String,
        #[zbus(header)] header: Header<'_>,
    ) {
        self.calls
            .log(format!("RegisterAgent {} {capability}", agent.as_str()));
        let sender = header.sender().unwrap().to_string();
        self.calls.0.lock().unwrap().agents.insert(sender, agent);
    }

    fn unregister_agent(&self, agent: OwnedObjectPath, #[zbus(header)] header: Header<'_>) {
        self.calls
            .log(format!("UnregisterAgent {}", agent.as_str()));
        let sender = header.sender().unwrap().to_string();
        self.calls.0.lock().unwrap().agents.remove(&sender);
    }

    fn request_default_agent(&self, agent: OwnedObjectPath) {
        self.calls
            .log(format!("RequestDefaultAgent {}", agent.as_str()));
    }
}

struct Adapter {
    powered: bool,
    /// The bus clients scanning; BlueZ ends a client's scan when the client leaves the bus.
    scanning: Mutex<Vec<String>>,
    bus: zbus::Connection,
    calls: Recorder,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    async fn start_discovery(&self, #[zbus(header)] header: Header<'_>) {
        let hangs = self.calls.0.lock().unwrap().scans_hang;
        if hangs {
            std::future::pending::<()>().await;
        }
        self.calls.log("StartDiscovery".into());
        let scanner = self.calls.scanner(&header);
        self.scanning.lock().unwrap().push(scanner);
    }

    fn stop_discovery(&self, #[zbus(header)] header: Header<'_>) {
        self.calls.log("StopDiscovery".into());
        let scanner = self.calls.scanner(&header);
        self.scanning
            .lock()
            .unwrap()
            .retain(|client| *client != scanner);
    }

    fn remove_device(&self, device: OwnedObjectPath) {
        self.calls.log(format!("RemoveDevice {}", device.as_str()));
    }

    #[zbus(property)]
    fn powered(&self) -> bool {
        self.powered
    }

    #[zbus(property)]
    fn set_powered(&mut self, powered: bool) {
        self.powered = powered;
        if !powered {
            self.scanning.lock().unwrap().clear();
        }
        self.calls.log(format!("Powered {powered}"));
    }

    #[zbus(property)]
    async fn discovering(&self) -> bool {
        let scanning = self.scanning.lock().unwrap().clone();
        let bus = zbus::fdo::DBusProxy::new(&self.bus).await.unwrap();
        for client in scanning {
            let client = BusName::try_from(client).unwrap();
            if bus.name_has_owner(client).await.unwrap() {
                return true;
            }
        }
        false
    }
}

/// The event that lifts the soft block from every Bluetooth radio: `rfkill_event` with type
/// Bluetooth (2), op change-all (3) and soft block 0.
const UNBLOCK_BLUETOOTH: [u8; 8] = [0, 0, 0, 0, 2, 3, 0, 0];

/// What the radio switch does to the Bluetooth radio.
#[derive(Clone, Copy, PartialEq)]
enum Radio {
    Free,
    /// The phone shell's Bluetooth switch is off.
    SoftBlocked,
    /// A hardware switch holds the radio off.
    HardBlocked,
}

/// The adapter's properties on a phone whose radio switch blocks Bluetooth, answering as BlueZ
/// 5.82 does: `Powered = true` gets a plain `Failed` for as long as the radio is blocked. zbus
/// answers a property write only with a standard D-Bus error, so this serves the adapter's
/// `Properties.Set` itself.
struct BlockedAdapterProperties {
    rfkill: std::path::PathBuf,
    /// The Bluetooth radio's directory under `/sys/class/rfkill`.
    radio: std::path::PathBuf,
    /// How many more times BlueZ answers `Busy` once the block is lifted, while it brings the
    /// adapter back.
    settling: u32,
    calls: Recorder,
}

impl BlockedAdapterProperties {
    /// The kernel lifts the soft block the moment the event is written to the rfkill device.
    fn blocked(&self) -> bool {
        if std::fs::read(&self.rfkill).is_ok_and(|event| event == UNBLOCK_BLUETOOTH) {
            std::fs::write(self.radio.join("soft"), "0\n").unwrap();
        }
        ["soft", "hard"]
            .iter()
            .any(|block| std::fs::read_to_string(self.radio.join(block)).unwrap() == "1\n")
    }
}

#[zbus::interface(name = "org.freedesktop.DBus.Properties")]
impl BlockedAdapterProperties {
    async fn set(
        &mut self,
        interface_name: String,
        property_name: String,
        value: OwnedValue,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> Result<(), BluezError> {
        assert_eq!(
            (interface_name.as_str(), property_name.as_str()),
            ("org.bluez.Adapter1", "Powered")
        );
        let powered = bool::try_from(value).unwrap();
        if powered && self.blocked() {
            self.calls.log("Powered true while blocked".into());
            return Err(BluezError::Failed("Failed".into()));
        }
        if powered && self.settling > 0 {
            self.settling -= 1;
            self.calls.log("Powered true while settling".into());
            return Err(BluezError::Busy("Busy".into()));
        }
        let adapter = server.interface::<_, Adapter>(HCI0).await.unwrap();
        adapter.get_mut().await.set_powered(powered);
        Ok(())
    }
}

struct Device {
    path: String,
    adapter: OwnedObjectPath,
    address: &'static str,
    /// The name the device told, if it ever did.
    name: Option<&'static str>,
    icon: &'static str,
    paired: AtomicBool,
    connected: bool,
    trusted: bool,
    link: Link,
    calls: Recorder,
    bus: zbus::Connection,
    /// CancelPairing reached the device while it paired.
    cancelled: AtomicBool,
}

impl Device {
    /// Asks the agent of the client that asked for the pairing, as BlueZ does; `None` when that
    /// client has none.
    async fn ask_agent<B>(
        &self,
        sender: &str,
        method: &str,
        body: &B,
    ) -> Option<zbus::Result<zbus::message::Message>>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        let agent = self.calls.0.lock().unwrap().agents.get(sender).cloned()?;
        self.calls.log(format!("{method} {}", agent.as_str()));
        let asked = self
            .bus
            .call_method(Some(sender), agent.as_str(), Some(AGENT1), method, body);
        Some(
            match tokio::time::timeout(std::time::Duration::from_millis(500), asked).await {
                Ok(answer) => answer,
                Err(_) => {
                    // BlueZ gives up and tells the agent.
                    self.calls.log(format!("Cancel {}", agent.as_str()));
                    let _ = self
                        .bus
                        .call_method(Some(sender), agent.as_str(), Some(AGENT1), "Cancel", &())
                        .await;
                    Err(zbus::Error::InputOutput(Arc::new(
                        std::io::ErrorKind::TimedOut.into(),
                    )))
                }
            },
        )
    }

    fn bonded(&self) -> Result<(), BluezError> {
        self.paired.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// How BlueZ ends a pairing whose agent said no or did not answer.
fn agent_refused(answer: &zbus::Error) -> BluezError {
    match answer {
        zbus::Error::MethodError(name, _, _) if name.as_str() == "org.bluez.Error.Rejected" => {
            BluezError::AuthenticationRejected("Authentication Rejected".into())
        }
        _ => BluezError::AuthenticationCanceled("Authentication Canceled".into()),
    }
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Device {
    async fn pair(&self, #[zbus(header)] header: Header<'_>) -> Result<(), BluezError> {
        self.calls.log(format!("Pair {}", self.path));
        let sender = header.sender().unwrap().to_string();
        let device = path(&self.path);
        // Without an agent BlueZ cannot show or take a code: the pairing fails.
        let no_agent = || BluezError::AuthenticationCanceled("Authentication Canceled".into());
        match self.link {
            Link::Works => self.bonded(),
            #[cfg(test)]
            Link::RefusesPairing => Err(BluezError::AuthenticationFailed(
                "Authentication Failed".into(),
            )),
            #[cfg(test)]
            Link::Unconfirmed => Err(BluezError::AuthenticationCanceled(
                "Authentication Canceled".into(),
            )),
            Link::Unreachable => Err(BluezError::ConnectionAttemptFailed("Page Timeout".into())),
            Link::Compare => {
                match self
                    .ask_agent(&sender, "RequestConfirmation", &(device, PASSKEY))
                    .await
                {
                    None => Err(no_agent()),
                    Some(Ok(_)) => self.bonded(),
                    Some(Err(answer)) => Err(agent_refused(&answer)),
                }
            }
            Link::EnterCode => match self.ask_agent(&sender, "RequestPasskey", &(device,)).await {
                None => Err(no_agent()),
                Some(Ok(reply)) if reply.body().deserialize::<u32>().ok() == Some(PASSKEY) => {
                    self.bonded()
                }
                Some(Ok(_)) => Err(BluezError::AuthenticationFailed(
                    "Authentication Failed".into(),
                )),
                Some(Err(answer)) => Err(agent_refused(&answer)),
            },
            #[cfg(test)]
            Link::TypeOnDevice | Link::TypePinOnDevice => {
                let shown = if self.link == Link::TypeOnDevice {
                    self.ask_agent(&sender, "DisplayPasskey", &(device, PASSKEY, 0u16))
                        .await
                } else {
                    self.ask_agent(&sender, "DisplayPinCode", &(device, "004321"))
                        .await
                };
                match shown {
                    None => return Err(no_agent()),
                    Some(Err(answer)) => return Err(agent_refused(&answer)),
                    Some(Ok(_)) => {}
                }
                // The person types on the device; CancelPairing stops it first.
                for _ in 0..30 {
                    if self.cancelled.load(Ordering::SeqCst) {
                        return Err(BluezError::AuthenticationCanceled(
                            "Authentication Canceled".into(),
                        ));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                self.bonded()
            }
            #[cfg(test)]
            Link::Authorize | Link::AuthorizeForeign => {
                let target = if self.link == Link::Authorize {
                    device
                } else {
                    OwnedObjectPath::try_from(device_path(HCI0, SPEAKER)).unwrap()
                };
                match self
                    .ask_agent(&sender, "RequestAuthorization", &(target,))
                    .await
                {
                    None => Err(no_agent()),
                    Some(Ok(_)) => self.bonded(),
                    Some(Err(answer)) => Err(agent_refused(&answer)),
                }
            }
        }
    }

    fn cancel_pairing(&self) {
        self.calls.log(format!("CancelPairing {}", self.path));
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn connect(&mut self) -> Result<(), BluezError> {
        self.calls.log(format!("Connect {}", self.path));
        if self.link == Link::Unreachable {
            return Err(BluezError::Failed("br-connection-page-timeout".into()));
        }
        self.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) {
        self.calls.log(format!("Disconnect {}", self.path));
        self.connected = false;
    }

    #[zbus(property)]
    fn adapter(&self) -> OwnedObjectPath {
        self.adapter.clone()
    }
    #[zbus(property)]
    fn address(&self) -> String {
        self.address.to_owned()
    }
    /// BlueZ has no `Name` property for a device that never told its name.
    #[zbus(property, name = "Name")]
    fn told_name(&self) -> zbus::fdo::Result<String> {
        self.name
            .map(str::to_owned)
            .ok_or_else(|| zbus::fdo::Error::UnknownProperty("Name".into()))
    }
    /// BlueZ falls back to the address, written with dashes.
    #[zbus(property)]
    fn alias(&self) -> String {
        self.name
            .map(str::to_owned)
            .unwrap_or_else(|| self.address.replace(':', "-"))
    }
    #[zbus(property)]
    fn icon(&self) -> String {
        self.icon.to_owned()
    }
    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired.load(Ordering::SeqCst)
    }
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected
    }
    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted
    }
    #[zbus(property)]
    fn set_trusted(&mut self, trusted: bool) {
        self.trusted = trusted;
        self.calls.log(format!("Trusted {trusted} {}", self.path));
    }
}

struct Battery {
    percent: u8,
}

#[zbus::interface(name = "org.bluez.Battery1")]
impl Battery {
    #[zbus(property)]
    fn percentage(&self) -> u8 {
        self.percent
    }
}

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

fn device_path(adapter: &str, address: &str) -> String {
    format!("{adapter}/dev_{}", address.replace(':', "_"))
}

const HCI0: &str = "/org/bluez/hci0";
const HCI1: &str = "/org/bluez/hci1";
const BUDS: &str = "AA:00:00:00:00:02";
const KEYBOARD: &str = "AA:00:00:00:00:03";
const SPEAKER: &str = "AA:00:00:00:00:01";
const BEACON: &str = "AA:00:00:00:00:08";

struct Setup {
    adapter: bool,
    link: Link,
    radio: Radio,
    /// The kernel's user may write the rfkill device.
    rfkill_writable: bool,
    /// How many times BlueZ still refuses to power the adapter once the radio's block is lifted.
    settling: u32,
    /// Shortens the wait a test is about.
    shorten: fn(&mut DeviceWaits),
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            adapter: true,
            link: Link::Works,
            radio: Radio::Free,
            rfkill_writable: true,
            settling: 0,
            shorten: |_| {},
        }
    }
}

/// A phone whose adapter knows connected earbuds that report their battery, a paired speaker and
/// laptop, nearby unpaired devices and a beacon that never told its name; a second adapter knows
/// one more speaker.
pub struct Phone {
    _temp: TestTempDir,
    _bus: PrivateBus,
    _service: zbus::Connection,
    pub services: Arc<DeviceServices>,
    calls: Recorder,
}

async fn phone(setup: Setup) -> Phone {
    let temp = TestTempDir::new("device-bluetooth");
    let bus = PrivateBus::start(temp.path(), "system");
    let service = bus.serve("org.bluez").await;
    let calls = Recorder::default();
    let server = service.object_server();
    let devices = [
        (
            HCI0,
            SPEAKER,
            Some("Kitchen Speaker"),
            "audio-card",
            true,
            false,
        ),
        (HCI0, BUDS, Some("Buds"), "audio-headphones", true, true),
        (
            HCI0,
            KEYBOARD,
            Some("Keyboard K380"),
            "input-keyboard",
            false,
            false,
        ),
        (
            HCI0,
            "AA:00:00:00:00:04",
            Some("Arc Mouse"),
            "input-mouse",
            false,
            false,
        ),
        (
            HCI0,
            "AA:00:00:00:00:05",
            Some("Pixel"),
            "phone",
            false,
            false,
        ),
        (
            HCI0,
            "AA:00:00:00:00:06",
            Some("Laptop"),
            "computer",
            true,
            false,
        ),
        (
            HCI0,
            "AA:00:00:00:00:07",
            Some("Controller"),
            "input-gaming",
            false,
            false,
        ),
        (HCI0, BEACON, None, "", false, false),
        (
            HCI1,
            "BB:00:00:00:00:01",
            Some("Garden Speaker"),
            "audio-card",
            true,
            true,
        ),
    ];
    for (adapter_path, address, name, icon, paired, connected) in devices {
        let device = device_path(adapter_path, address);
        server
            .at(
                device.as_str(),
                Device {
                    path: device.clone(),
                    adapter: path(adapter_path),
                    address,
                    name,
                    icon,
                    paired: AtomicBool::new(paired),
                    connected,
                    trusted: paired,
                    link: setup.link,
                    calls: calls.clone(),
                    bus: service.clone(),
                    cancelled: AtomicBool::new(false),
                },
            )
            .await
            .unwrap();
    }
    server
        .at(device_path(HCI0, BUDS), Battery { percent: 80 })
        .await
        .unwrap();
    let rfkill = temp.path().join("rfkill");
    if setup.rfkill_writable {
        std::fs::write(&rfkill, b"").unwrap();
    }
    // The Wi-Fi radio's switch says nothing about Bluetooth.
    let rfkill_dir = temp.path().join("rfkill-state");
    let radios = [
        ("rfkill0", "wlan", true, true),
        (
            "rfkill1",
            "bluetooth",
            setup.radio == Radio::SoftBlocked,
            setup.radio == Radio::HardBlocked,
        ),
    ];
    for (radio, kind, soft, hard) in radios {
        let radio = rfkill_dir.join(radio);
        std::fs::create_dir_all(&radio).unwrap();
        std::fs::write(radio.join("type"), format!("{kind}\n")).unwrap();
        std::fs::write(radio.join("soft"), format!("{}\n", u8::from(soft))).unwrap();
        std::fs::write(radio.join("hard"), format!("{}\n", u8::from(hard))).unwrap();
    }
    if setup.adapter {
        for adapter_path in [HCI1, HCI0] {
            server
                .at(
                    adapter_path,
                    Adapter {
                        powered: setup.radio == Radio::Free,
                        scanning: Mutex::default(),
                        bus: service.clone(),
                        calls: calls.clone(),
                    },
                )
                .await
                .unwrap();
        }
    }
    if setup.radio != Radio::Free {
        server
            .remove::<zbus::fdo::Properties, _>(HCI0)
            .await
            .unwrap();
        let properties = BlockedAdapterProperties {
            rfkill: rfkill.clone(),
            radio: rfkill_dir.join("rfkill1"),
            settling: setup.settling,
            calls: calls.clone(),
        };
        server.at(HCI0, properties).await.unwrap();
    }
    server
        .at(
            "/org/bluez",
            AgentManager {
                calls: calls.clone(),
            },
        )
        .await
        .unwrap();
    // Last, so the manager announces the whole tree at once, as zbus recommends.
    server.at("/", zbus::fdo::ObjectManager).await.unwrap();
    let mut environment = bus.environment(temp.path());
    environment.rfkill = rfkill;
    environment.rfkill_dir = rfkill_dir;
    (setup.shorten)(&mut environment.waits);
    Phone {
        _temp: temp,
        _bus: bus,
        _service: service,
        services: Arc::new(DeviceServices::new(environment)),
        calls,
    }
}

/// A phone whose keyboard pairs by comparing a code, for the runtime's pairing card.
pub async fn comparing_phone() -> Phone {
    phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await
}

/// A phone whose keyboard shows a code the person types into the card.
pub async fn entering_phone() -> Phone {
    phone(Setup {
        link: Link::EnterCode,
        ..Setup::default()
    })
    .await
}

/// A phone whose keyboard pairs without asking anything.
pub async fn just_works_phone() -> Phone {
    phone(Setup::default()).await
}

impl Phone {
    /// What reached BlueZ, in order.
    pub fn bluez_log(&self) -> Vec<String> {
        self.log()
    }

    #[cfg(test)]
    async fn bluetooth(&self, command: BluetoothCommand) -> Result<BluetoothState, DaemonError> {
        bluetooth(&self.services, command).await
    }

    fn log(&self) -> Vec<String> {
        self.calls.0.lock().unwrap().log.clone()
    }

    #[cfg(test)]
    fn scanners(&self) -> Vec<String> {
        self.calls.0.lock().unwrap().scanners.clone()
    }

    #[cfg(test)]
    fn rfkill(&self) -> Vec<u8> {
        std::fs::read(self._temp.path().join("rfkill")).unwrap()
    }

    #[cfg(test)]
    async fn on_bus(&self, client: &str) -> bool {
        zbus::fdo::DBusProxy::new(&self._service)
            .await
            .unwrap()
            .name_has_owner(BusName::try_from(client).unwrap())
            .await
            .unwrap()
    }
}

#[cfg(test)]
async fn bluetooth(
    services: &DeviceServices,
    command: BluetoothCommand,
) -> Result<BluetoothState, DaemonError> {
    match services.handle(DeviceCommand::Bluetooth(command)).await? {
        DeviceResult::Bluetooth { bluetooth } => Ok(bluetooth),
        other => panic!("expected the Bluetooth state, got {other:?}"),
    }
}

#[cfg(test)]
fn device(
    address: &str,
    name: &str,
    kind: Kind,
    paired: bool,
    connected: bool,
    battery_percent: Option<u8>,
) -> BluetoothDevice {
    BluetoothDevice {
        address: address.into(),
        name: name.into(),
        kind,
        paired,
        connected,
        battery_percent,
    }
}

#[cfg(test)]
fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lists_connected_then_paired_then_by_name_with_kinds_and_battery() {
    let phone = phone(Setup::default()).await;

    let bluetooth = phone.bluetooth(BluetoothCommand::Status).await.unwrap();

    assert_eq!(
        bluetooth,
        BluetoothState {
            enabled: true,
            discovering: false,
            devices: vec![
                device(BUDS, "Buds", Kind::Audio, true, true, Some(80)),
                device(SPEAKER, "Kitchen Speaker", Kind::Audio, true, false, None),
                device(
                    "AA:00:00:00:00:06",
                    "Laptop",
                    Kind::Computer,
                    true,
                    false,
                    None
                ),
                device(
                    "AA:00:00:00:00:04",
                    "Arc Mouse",
                    Kind::Pointer,
                    false,
                    false,
                    None
                ),
                device(
                    "AA:00:00:00:00:07",
                    "Controller",
                    Kind::Other,
                    false,
                    false,
                    None
                ),
                device(
                    KEYBOARD,
                    "Keyboard K380",
                    Kind::Keyboard,
                    false,
                    false,
                    None
                ),
                device(
                    "AA:00:00:00:00:05",
                    "Pixel",
                    Kind::Phone,
                    false,
                    false,
                    None
                ),
            ],
        }
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_never_told_its_name_shows_only_once_paired() {
    let phone = phone(Setup::default()).await;
    let shows = |bluetooth: &BluetoothState| {
        bluetooth
            .devices
            .iter()
            .find(|device| device.address == BEACON)
            .cloned()
    };

    let before = phone.bluetooth(BluetoothCommand::Status).await.unwrap();
    // Still known by its address, so it can be paired.
    let paired = phone
        .bluetooth(BluetoothCommand::Pair {
            address: BEACON.into(),
        })
        .await
        .unwrap();

    assert_eq!(shows(&before), None);
    assert_eq!(
        shows(&paired),
        Some(device(
            BEACON,
            "AA-00-00-00-00-08",
            Kind::Other,
            true,
            false,
            None
        ))
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_switch_and_the_scan_reach_bluez_and_the_scan_outlives_the_request() {
    let phone = phone(Setup::default()).await;

    let off = phone
        .bluetooth(BluetoothCommand::SetEnabled { enabled: false })
        .await
        .unwrap();
    let (off_code, _) = code(
        phone
            .bluetooth(BluetoothCommand::SetDiscovering { on: true })
            .await
            .unwrap_err(),
    );
    phone
        .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
        .await
        .unwrap();
    let scanning = phone
        .bluetooth(BluetoothCommand::SetDiscovering { on: true })
        .await
        .unwrap();
    let scanner = phone.scanners()[0].clone();
    let scanner_stays = phone.on_bus(&scanner).await;
    let stopped = phone
        .bluetooth(BluetoothCommand::SetDiscovering { on: false })
        .await
        .unwrap();

    assert!(!off.enabled);
    assert_eq!(off_code, "bluetooth_off");
    assert!(scanning.enabled && scanning.discovering);
    assert!(
        scanner_stays,
        "BlueZ ends a scan when its client leaves the bus"
    );
    assert!(!stopped.discovering);
    assert_eq!(phone.scanners(), vec![scanner.clone(), scanner]);
    assert_eq!(
        phone.log(),
        vec![
            "Powered false",
            "Powered true",
            "StartDiscovery",
            "StopDiscovery"
        ]
    );
    assert_eq!(
        phone.rfkill(),
        b"",
        "the switch leaves the radio switch alone"
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_ends_by_itself_when_its_time_is_up() {
    let phone = phone(Setup {
        shorten: |waits| waits.bluetooth_scan = Duration::from_millis(300),
        ..Setup::default()
    })
    .await;

    let scanning = phone
        .bluetooth(BluetoothCommand::SetDiscovering { on: true })
        .await
        .unwrap();
    let scanner = phone.scanners()[0].clone();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while phone.on_bus(&scanner).await {
        assert!(
            std::time::Instant::now() < deadline,
            "the scan's connection is still on the bus long after its time was up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let after = phone.bluetooth(BluetoothCommand::Status).await.unwrap();

    assert!(scanning.discovering);
    assert!(!after.discovering);
    assert_eq!(phone.log(), vec!["StartDiscovery"]);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scan_bluez_never_answers_ends_in_time_and_blocks_no_other_request() {
    let phone = phone(Setup {
        shorten: |waits| waits.call = Duration::from_secs(4),
        ..Setup::default()
    })
    .await;
    phone.calls.0.lock().unwrap().scans_hang = true;

    let services = Arc::clone(&phone.services);
    let stuck = tokio::spawn(async move {
        bluetooth(&services, BluetoothCommand::SetDiscovering { on: true }).await
    });
    // Let the scan request reach BlueZ first.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let meanwhile = tokio::time::timeout(
        Duration::from_millis(1500),
        phone.bluetooth(BluetoothCommand::SetDiscovering { on: false }),
    )
    .await;
    let stuck = code(stuck.await.unwrap().unwrap_err());

    assert!(
        matches!(meanwhile, Ok(Ok(_))),
        "stopping the scan waited for the stuck request: {meanwhile:?}"
    );
    assert_eq!(
        stuck,
        (
            "bluetooth_unavailable".to_owned(),
            "The Bluetooth service of this machine did not answer in time. Try again.".to_owned()
        )
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_on_lifts_the_phone_shells_radio_block() {
    let phone = phone(Setup {
        radio: Radio::SoftBlocked,
        ..Setup::default()
    })
    .await;

    let on = phone
        .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
        .await
        .unwrap();

    assert!(on.enabled);
    assert_eq!(phone.rfkill(), UNBLOCK_BLUETOOTH);
    assert_eq!(phone.log(), vec!["Powered true"]);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_on_asks_again_while_bluez_brings_the_unblocked_adapter_back() {
    let phone = phone(Setup {
        radio: Radio::SoftBlocked,
        settling: 2,
        ..Setup::default()
    })
    .await;

    let on = phone
        .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
        .await
        .unwrap();

    assert!(on.enabled);
    assert_eq!(
        phone.log(),
        vec![
            "Powered true while settling",
            "Powered true while settling",
            "Powered true"
        ]
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unblocked_radio_bluez_keeps_refusing_ends_in_time_as_refused() {
    let phone = phone(Setup {
        radio: Radio::SoftBlocked,
        settling: u32::MAX,
        shorten: |waits| waits.bluetooth_unblock = Duration::from_millis(500),
        ..Setup::default()
    })
    .await;

    let refusal = code(
        phone
            .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        refusal,
        (
            "bluetooth_refused".to_owned(),
            "The Bluetooth service of this machine refused it. Try again.".to_owned()
        )
    );
    assert_eq!(phone.rfkill(), UNBLOCK_BLUETOOTH);
    let log = phone.log();
    assert!(
        !log.is_empty() && log.iter().all(|call| call == "Powered true while settling"),
        "BlueZ was asked to power the unblocked radio and never did: {log:?}"
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_radio_block_chariox_may_not_lift_sends_the_person_to_the_phones_settings() {
    let phone = phone(Setup {
        radio: Radio::SoftBlocked,
        rfkill_writable: false,
        ..Setup::default()
    })
    .await;

    let refusal = code(
        phone
            .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        refusal,
        (
            "bluetooth_blocked".to_owned(),
            "Bluetooth is switched off at the phone's radio switch, and this machine does not let Chariox switch it back. Turn Bluetooth on in the phone's own settings.".to_owned()
        )
    );
    assert_eq!(phone.log(), Vec::<String>::new());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hardware_radio_block_sends_the_person_to_that_switch() {
    let phone = phone(Setup {
        radio: Radio::HardBlocked,
        ..Setup::default()
    })
    .await;

    let refusal = code(
        phone
            .bluetooth(BluetoothCommand::SetEnabled { enabled: true })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        refusal,
        (
            "bluetooth_blocked".to_owned(),
            "Bluetooth is blocked by airplane mode or a hardware switch. Turn that off, then turn Bluetooth on.".to_owned()
        )
    );
    assert_eq!(
        phone.rfkill(),
        b"",
        "only the person can lift a hardware block"
    );
    assert_eq!(phone.log(), Vec::<String>::new());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_trusts_the_device_after_bluez_pairs_it_through_the_kernels_own_agent() {
    let phone = phone(Setup::default()).await;
    let keyboard = device_path(HCI0, KEYBOARD);

    let bluetooth = phone
        .bluetooth(BluetoothCommand::Pair {
            address: KEYBOARD.into(),
        })
        .await
        .unwrap();

    // Never the default agent: the phone shell's own agent keeps every other pairing.
    assert_eq!(
        phone.log(),
        vec![
            registered(),
            format!("Pair {keyboard}"),
            unregistered(),
            format!("Trusted true {keyboard}")
        ]
    );
    let paired = bluetooth
        .devices
        .iter()
        .find(|device| device.address == KEYBOARD)
        .unwrap();
    assert!(paired.paired);
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_disconnect_and_forget_reach_the_named_device() {
    let phone = phone(Setup::default()).await;

    let connected = phone
        .bluetooth(BluetoothCommand::Connect {
            address: SPEAKER.to_lowercase(),
        })
        .await
        .unwrap();
    phone
        .bluetooth(BluetoothCommand::Disconnect {
            address: BUDS.into(),
        })
        .await
        .unwrap();
    phone
        .bluetooth(BluetoothCommand::Forget {
            address: SPEAKER.into(),
        })
        .await
        .unwrap();

    let speaker = device_path(HCI0, SPEAKER);
    assert!(
        connected
            .devices
            .iter()
            .any(|device| device.address == SPEAKER && device.connected),
        "{connected:?}"
    );
    assert_eq!(
        phone.log(),
        vec![
            format!("Connect {speaker}"),
            format!("Disconnect {}", device_path(HCI0, BUDS)),
            format!("RemoveDevice {speaker}"),
        ]
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_address_says_to_scan() {
    let phone = phone(Setup::default()).await;

    // The second adapter's speaker is not this adapter's device.
    let (code, message) = code(
        phone
            .bluetooth(BluetoothCommand::Connect {
                address: "BB:00:00:00:00:01".into(),
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        (code.as_str(), message.as_str()),
        (
            "bluetooth_device_unknown",
            "No Bluetooth device BB:00:00:00:00:01 is known. Scan and try again."
        )
    );
    assert!(phone.log().is_empty());
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_bluetooth_says_so() {
    let phone = phone(Setup {
        adapter: false,
        ..Setup::default()
    })
    .await;

    let (code, message) = code(phone.bluetooth(BluetoothCommand::Status).await.unwrap_err());

    assert_eq!(
        (code.as_str(), message.as_str()),
        ("bluetooth_absent", "This machine has no Bluetooth adapter.")
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_the_device_refuses_says_to_check_the_code_and_trusts_nothing() {
    let phone = phone(Setup {
        link: Link::RefusesPairing,
        ..Setup::default()
    })
    .await;

    let (code, message) = code(
        phone
            .bluetooth(BluetoothCommand::Pair {
                address: KEYBOARD.into(),
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        (code.as_str(), message.as_str()),
        (
            "bluetooth_pairing_failed",
            "Keyboard K380 and the phone did not agree on the pairing. If either shows a code, check it is the same on both and confirm it, or type the device's code on the phone, then pair again."
        )
    );
    assert_eq!(
        phone.log(),
        vec![
            registered(),
            format!("Pair {}", device_path(HCI0, KEYBOARD)),
            unregistered()
        ]
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_nobody_confirms_says_to_confirm_it() {
    let phone = phone(Setup {
        link: Link::Unconfirmed,
        ..Setup::default()
    })
    .await;

    let refusal = code(
        phone
            .bluetooth(BluetoothCommand::Pair {
                address: KEYBOARD.into(),
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(
        refusal,
        (
            "bluetooth_pairing_timeout".to_owned(),
            "Pairing with Keyboard K380 was not confirmed in time. Put it in pairing mode, pair again, and confirm on the device and on the phone's screen.".to_owned()
        )
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_is_off_or_far_says_to_turn_it_on_and_bring_it_closer() {
    let phone = phone(Setup {
        link: Link::Unreachable,
        ..Setup::default()
    })
    .await;
    let unreachable = |name: &str| {
        (
            "bluetooth_device_unreachable".to_owned(),
            format!("{name} does not answer. Turn the device on and bring it closer."),
        )
    };

    let pairing = code(
        phone
            .bluetooth(BluetoothCommand::Pair {
                address: KEYBOARD.into(),
            })
            .await
            .unwrap_err(),
    );
    let connecting = code(
        phone
            .bluetooth(BluetoothCommand::Connect {
                address: SPEAKER.into(),
            })
            .await
            .unwrap_err(),
    );

    assert_eq!(pairing, unreachable("Keyboard K380"));
    assert_eq!(connecting, unreachable("Kitchen Speaker"));
}

#[cfg(test)]
const KERNEL_AGENT: &str = "/ai/chariox/bluetooth/agent";

#[cfg(test)]
fn registered() -> String {
    format!("RegisterAgent {KERNEL_AGENT} KeyboardDisplay")
}

#[cfg(test)]
fn unregistered() -> String {
    format!("UnregisterAgent {KERNEL_AGENT}")
}

/// The person's side of a pairing: what each question asked and whether it was withdrawn
/// unanswered.
#[cfg(test)]
#[derive(Clone, Default)]
struct Person {
    asked: Arc<Mutex<Vec<PairingQuestion>>>,
    withdrawn: Arc<AtomicBool>,
}

/// Withdrawn when the question is dropped before it is answered.
#[cfg(test)]
struct Open {
    withdrawn: Arc<AtomicBool>,
    answered: bool,
}

#[cfg(test)]
impl Drop for Open {
    fn drop(&mut self) {
        if !self.answered {
            self.withdrawn.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
impl Person {
    /// Answers every question with `answer`; `None` never answers.
    fn answering(&self, answer: Option<PairingAnswer>) -> PairingAsker {
        let person = self.clone();
        Arc::new(move |question| {
            person.asked.lock().unwrap().push(question);
            let answer = answer.clone();
            let open = Open {
                withdrawn: person.withdrawn.clone(),
                answered: false,
            };
            Box::pin(async move {
                // The whole guard lives as long as the question.
                let mut open = open;
                let Some(answer) = answer else {
                    return std::future::pending().await;
                };
                open.answered = true;
                answer
            })
        })
    }

    fn asked(&self) -> Vec<PairingQuestion> {
        self.asked.lock().unwrap().clone()
    }

    fn withdrawn(&self) -> bool {
        self.withdrawn.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
impl Phone {
    async fn pair_asking(
        &self,
        address: &str,
        pairing: Option<PairingAsker>,
    ) -> Result<BluetoothState, DaemonError> {
        let command = DeviceCommand::Bluetooth(BluetoothCommand::Pair {
            address: address.into(),
        });
        match self
            .services
            .handle_asking(command, |_, _| async { Ok(None) }, pairing)
            .await?
        {
            DeviceResult::Bluetooth { bluetooth } => Ok(bluetooth),
            other => panic!("expected the Bluetooth state, got {other:?}"),
        }
    }
}

#[cfg(test)]
fn paired(state: &BluetoothState, address: &str) -> bool {
    state
        .devices
        .iter()
        .find(|device| device.address == address)
        .unwrap()
        .paired
}

#[cfg(test)]
fn question(ask: PairingAsk) -> PairingQuestion {
    PairingQuestion {
        device: "Keyboard K380".into(),
        ask,
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_to_compare_is_asked_with_the_code_and_the_device_is_trusted_only_after_pair() {
    let phone = phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await;
    let person = Person::default();
    let keyboard = device_path(HCI0, KEYBOARD);

    let state = phone
        .pair_asking(
            KEYBOARD,
            Some(person.answering(Some(PairingAnswer::Pair(None)))),
        )
        .await
        .unwrap();

    assert_eq!(
        person.asked(),
        vec![question(PairingAsk::Compare("004321".into()))]
    );
    assert_eq!(
        phone.log(),
        vec![
            registered(),
            format!("Pair {keyboard}"),
            format!("RequestConfirmation {KERNEL_AGENT}"),
            unregistered(),
            format!("Trusted true {keyboard}")
        ]
    );
    assert!(paired(&state, KEYBOARD));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_the_person_declines_neither_pairs_nor_trusts_and_is_no_error() {
    let phone = phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await;
    let person = Person::default();
    let keyboard = device_path(HCI0, KEYBOARD);

    let state = phone
        .pair_asking(
            KEYBOARD,
            Some(person.answering(Some(PairingAnswer::DoNotPair))),
        )
        .await
        .unwrap();

    assert_eq!(
        person.asked(),
        vec![question(PairingAsk::Compare("004321".into()))]
    );
    assert_eq!(
        phone.log(),
        vec![
            registered(),
            format!("Pair {keyboard}"),
            format!("RequestConfirmation {KERNEL_AGENT}"),
            unregistered()
        ]
    );
    assert!(!paired(&state, KEYBOARD));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_nobody_answers_in_time_says_to_confirm_it_and_trusts_nothing() {
    let phone = phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await;
    let person = Person::default();

    let refusal = code(
        phone
            .pair_asking(
                KEYBOARD,
                Some(person.answering(Some(PairingAnswer::Unanswered))),
            )
            .await
            .unwrap_err(),
    );

    assert_eq!(refusal.0, "bluetooth_pairing_timeout");
    assert!(!phone.log().iter().any(|entry| entry.starts_with("Trusted")));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_bluez_cancels_is_withdrawn_and_nothing_is_trusted() {
    let phone = phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await;
    let person = Person::default();

    let refusal = code(
        phone
            .pair_asking(KEYBOARD, Some(person.answering(None)))
            .await
            .unwrap_err(),
    );

    assert_eq!(refusal.0, "bluetooth_pairing_timeout");
    assert_eq!(
        person.asked(),
        vec![question(PairingAsk::Compare("004321".into()))]
    );
    assert!(
        person.withdrawn(),
        "the cancelled question leaves every client"
    );
    assert!(phone.log().contains(&format!("Cancel {KERNEL_AGENT}")));
    assert!(!phone.log().iter().any(|entry| entry.starts_with("Trusted")));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_the_device_shows_is_typed_on_the_card_and_reaches_bluez() {
    let phone = phone(Setup {
        link: Link::EnterCode,
        ..Setup::default()
    })
    .await;
    let person = Person::default();

    let state = phone
        .pair_asking(
            KEYBOARD,
            Some(person.answering(Some(PairingAnswer::Pair(Some(" 004321 ".into()))))),
        )
        .await
        .unwrap();

    assert_eq!(person.asked(), vec![question(PairingAsk::EnterCode)]);
    assert!(paired(&state, KEYBOARD));
    assert!(phone
        .log()
        .contains(&format!("Trusted true {}", device_path(HCI0, KEYBOARD))));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_to_type_on_the_device_is_shown_until_the_pairing_ends() {
    let phone = phone(Setup {
        link: Link::TypeOnDevice,
        ..Setup::default()
    })
    .await;
    let person = Person::default();

    let state = phone
        .pair_asking(KEYBOARD, Some(person.answering(None)))
        .await
        .unwrap();

    assert_eq!(
        person.asked(),
        vec![question(PairingAsk::TypeOnDevice("004321".into()))]
    );
    assert!(
        person.withdrawn(),
        "the code leaves every client once the device paired"
    );
    assert!(paired(&state, KEYBOARD));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_a_code_typed_on_the_device_cancels_the_pairing_and_trusts_nothing() {
    let phone = phone(Setup {
        link: Link::TypeOnDevice,
        ..Setup::default()
    })
    .await;
    let person = Person::default();
    let keyboard = device_path(HCI0, KEYBOARD);

    let state = phone
        .pair_asking(
            KEYBOARD,
            Some(person.answering(Some(PairingAnswer::DoNotPair))),
        )
        .await
        .unwrap();

    assert!(phone.log().contains(&format!("CancelPairing {keyboard}")));
    assert!(!phone.log().iter().any(|entry| entry.starts_with("Trusted")));
    assert!(!paired(&state, KEYBOARD));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_anyone_to_answer_a_pairing_that_asks_does_not_happen() {
    let phone = phone(Setup {
        link: Link::Compare,
        ..Setup::default()
    })
    .await;

    let refusal = code(phone.pair_asking(KEYBOARD, None).await.unwrap_err());

    assert_eq!(refusal.0, "bluetooth_pairing_failed");
    assert!(!phone.log().iter().any(|entry| entry.starts_with("Trusted")));
}

/// The card showing the code runs out of time while the device still waits for it: the
/// pairing ends with the card, as "not confirmed in time", and nothing is trusted.
#[cfg(test)]
async fn an_unanswered_code_to_type_on_the_device_ends_the_pairing(link: Link) {
    let phone = phone(Setup {
        link,
        ..Setup::default()
    })
    .await;
    let person = Person::default();
    let keyboard = device_path(HCI0, KEYBOARD);

    let refusal = code(
        phone
            .pair_asking(
                KEYBOARD,
                Some(person.answering(Some(PairingAnswer::Unanswered))),
            )
            .await
            .unwrap_err(),
    );

    assert_eq!(
        person.asked(),
        vec![question(PairingAsk::TypeOnDevice("004321".into()))]
    );
    assert_eq!(refusal.0, "bluetooth_pairing_timeout");
    assert!(phone.log().contains(&format!("CancelPairing {keyboard}")));
    assert!(!phone.log().iter().any(|entry| entry.starts_with("Trusted")));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_passkey_to_type_on_the_device_ends_the_pairing() {
    an_unanswered_code_to_type_on_the_device_ends_the_pairing(Link::TypeOnDevice).await;
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_pin_code_to_type_on_the_device_ends_the_pairing() {
    an_unanswered_code_to_type_on_the_device_ends_the_pairing(Link::TypePinOnDevice).await;
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_authorization_allows_target_device_and_rejects_foreign_device() {
    let matching = phone(Setup {
        link: Link::Authorize,
        ..Setup::default()
    })
    .await;
    let person = Person::default();
    let state = matching
        .pair_asking(KEYBOARD, Some(person.answering(None)))
        .await
        .unwrap();
    assert!(paired(&state, KEYBOARD));
    assert!(
        person.asked().is_empty(),
        "target device needs no extra card"
    );
    assert!(matching
        .log()
        .contains(&format!("Trusted true {}", device_path(HCI0, KEYBOARD))));

    let foreign = phone(Setup {
        link: Link::AuthorizeForeign,
        ..Setup::default()
    })
    .await;
    let err = foreign
        .pair_asking(KEYBOARD, Some(person.answering(None)))
        .await
        .unwrap_err();
    assert_eq!(code(err).0, "bluetooth_pairing_failed");
    assert!(!foreign
        .log()
        .iter()
        .any(|entry| entry.starts_with("Trusted")));
}
