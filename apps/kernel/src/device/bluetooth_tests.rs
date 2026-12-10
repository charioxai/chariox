//! Bluetooth against a BlueZ stand-in served on a private D-Bus with BlueZ's own object paths,
//! interfaces and property names, listed through an object manager at `/` like BlueZ's.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{
    BluetoothCommand, BluetoothDevice, BluetoothDeviceKind as Kind, BluetoothState,
};
use crate::test_support::TestTempDir;
use std::sync::{Arc, Mutex};
use zbus::message::Header;
use zbus::zvariant::OwnedObjectPath;

#[derive(Default)]
struct Calls {
    /// What reached BlueZ, in order: `"<Member> <object path>"`, or `"Powered <bool>"`.
    log: Vec<String>,
    /// The bus client behind each StartDiscovery and StopDiscovery.
    scanners: Vec<String>,
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Calls>>);

impl Recorder {
    fn log(&self, entry: String) {
        self.0.lock().unwrap().log.push(entry);
    }

    fn scanner(&self, header: &Header<'_>) {
        let sender = header.sender().map(|name| name.to_string());
        self.0
            .lock()
            .unwrap()
            .scanners
            .push(sender.unwrap_or_default());
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum BluezError {
    #[zbus(error)]
    ZBus(zbus::Error),
    AuthenticationFailed(String),
}

struct Adapter {
    powered: bool,
    discovering: bool,
    calls: Recorder,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    fn start_discovery(&mut self, #[zbus(header)] header: Header<'_>) {
        self.discovering = true;
        self.calls.log("StartDiscovery".into());
        self.calls.scanner(&header);
    }

    fn stop_discovery(&mut self, #[zbus(header)] header: Header<'_>) {
        self.discovering = false;
        self.calls.log("StopDiscovery".into());
        self.calls.scanner(&header);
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
        self.discovering &= powered;
        self.calls.log(format!("Powered {powered}"));
    }

    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.discovering
    }
}

struct Device {
    path: String,
    adapter: OwnedObjectPath,
    address: &'static str,
    alias: &'static str,
    icon: &'static str,
    paired: bool,
    connected: bool,
    trusted: bool,
    refuse_pairing: bool,
    calls: Recorder,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Device {
    fn pair(&mut self) -> Result<(), BluezError> {
        self.calls.log(format!("Pair {}", self.path));
        if self.refuse_pairing {
            return Err(BluezError::AuthenticationFailed(
                "Authentication Failed".into(),
            ));
        }
        self.paired = true;
        Ok(())
    }

    fn connect(&mut self) {
        self.calls.log(format!("Connect {}", self.path));
        self.connected = true;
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
    #[zbus(property)]
    fn alias(&self) -> String {
        self.alias.to_owned()
    }
    #[zbus(property)]
    fn icon(&self) -> String {
        self.icon.to_owned()
    }
    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired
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

/// A phone whose adapter knows connected earbuds that report their battery, a paired speaker and
/// laptop, and nearby unpaired devices; a second adapter knows one more speaker.
struct Phone {
    _temp: TestTempDir,
    _bus: PrivateBus,
    service: zbus::Connection,
    services: DeviceServices,
    calls: Recorder,
}

async fn phone(adapter: bool, refuse_pairing: bool) -> Phone {
    let temp = TestTempDir::new("device-bluetooth");
    let bus = PrivateBus::start(temp.path(), "system");
    let service = bus.serve("org.bluez").await;
    let calls = Recorder::default();
    let server = service.object_server();
    let devices = [
        (HCI0, SPEAKER, "Kitchen Speaker", "audio-card", true, false),
        (HCI0, BUDS, "Buds", "audio-headphones", true, true),
        (
            HCI0,
            KEYBOARD,
            "Keyboard K380",
            "input-keyboard",
            false,
            false,
        ),
        (
            HCI0,
            "AA:00:00:00:00:04",
            "Arc Mouse",
            "input-mouse",
            false,
            false,
        ),
        (HCI0, "AA:00:00:00:00:05", "Pixel", "phone", false, false),
        (HCI0, "AA:00:00:00:00:06", "Laptop", "computer", true, false),
        (
            HCI0,
            "AA:00:00:00:00:07",
            "Controller",
            "input-gaming",
            false,
            false,
        ),
        (
            HCI1,
            "BB:00:00:00:00:01",
            "Garden Speaker",
            "audio-card",
            true,
            true,
        ),
    ];
    for (adapter_path, address, alias, icon, paired, connected) in devices {
        let device = device_path(adapter_path, address);
        server
            .at(
                device.as_str(),
                Device {
                    path: device.clone(),
                    adapter: path(adapter_path),
                    address,
                    alias,
                    icon,
                    paired,
                    connected,
                    trusted: paired,
                    refuse_pairing,
                    calls: calls.clone(),
                },
            )
            .await
            .unwrap();
    }
    server
        .at(device_path(HCI0, BUDS), Battery { percent: 80 })
        .await
        .unwrap();
    if adapter {
        for adapter_path in [HCI1, HCI0] {
            server
                .at(
                    adapter_path,
                    Adapter {
                        powered: true,
                        discovering: false,
                        calls: calls.clone(),
                    },
                )
                .await
                .unwrap();
        }
    }
    // Last, so the manager announces the whole tree at once, as zbus recommends.
    server.at("/", zbus::fdo::ObjectManager).await.unwrap();
    let services = DeviceServices::new(DeviceEnvironment {
        system_bus: BusAddress::At(bus.address.clone()),
        session_bus: BusAddress::At(bus.address.clone()),
        backlight_dir: temp.path().join("no-backlight"),
        runtime_dir: None,
    });
    Phone {
        _temp: temp,
        _bus: bus,
        service,
        services,
        calls,
    }
}

impl Phone {
    async fn bluetooth(&self, command: BluetoothCommand) -> Result<BluetoothState, DaemonError> {
        match self
            .services
            .handle(DeviceCommand::Bluetooth(command))
            .await?
        {
            DeviceResult::Bluetooth { bluetooth } => Ok(bluetooth),
            other => panic!("expected the Bluetooth state, got {other:?}"),
        }
    }

    fn log(&self) -> Vec<String> {
        self.calls.0.lock().unwrap().log.clone()
    }

    fn scanners(&self) -> Vec<String> {
        self.calls.0.lock().unwrap().scanners.clone()
    }

    async fn on_bus(&self, client: &str) -> bool {
        zbus::fdo::DBusProxy::new(&self.service)
            .await
            .unwrap()
            .name_has_owner(BusName::try_from(client).unwrap())
            .await
            .unwrap()
    }
}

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

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_lists_connected_then_paired_then_by_name_with_kinds_and_battery() {
    let phone = phone(true, false).await;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_switch_and_the_scan_reach_bluez_and_the_scan_outlives_the_request() {
    let phone = phone(true, false).await;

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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_trusts_the_device_after_bluez_pairs_it() {
    let phone = phone(true, false).await;
    let keyboard = device_path(HCI0, KEYBOARD);

    let bluetooth = phone
        .bluetooth(BluetoothCommand::Pair {
            address: KEYBOARD.into(),
        })
        .await
        .unwrap();

    assert_eq!(
        phone.log(),
        vec![
            format!("Pair {keyboard}"),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_disconnect_and_forget_reach_the_named_device() {
    let phone = phone(true, false).await;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_address_says_to_scan() {
    let phone = phone(true, false).await;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_bluetooth_says_so() {
    let phone = phone(false, false).await;

    let (code, message) = code(phone.bluetooth(BluetoothCommand::Status).await.unwrap_err());

    assert_eq!(
        (code.as_str(), message.as_str()),
        ("bluetooth_absent", "This machine has no Bluetooth adapter.")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_pairing_says_to_put_the_device_in_pairing_mode_and_trusts_nothing() {
    let phone = phone(true, true).await;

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
            "Pairing with Keyboard K380 failed. Put it in pairing mode and try again."
        )
    );
    assert_eq!(
        phone.log(),
        vec![format!("Pair {}", device_path(HCI0, KEYBOARD))]
    );
}
