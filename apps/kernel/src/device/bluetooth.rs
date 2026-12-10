//! Bluetooth through BlueZ, the service the phone shell's own Bluetooth panel uses: the same
//! switch, the same scan and the same paired devices.
use crate::error::DaemonError;
use crate::local::{BluetoothCommand, BluetoothDevice, BluetoothDeviceKind, BluetoothState};
use std::collections::HashMap;
use tokio::sync::Mutex;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};
use zbus::Connection;

const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const BLUEZ_ERROR: &str = "org.bluez.Error.";

type Properties = HashMap<String, OwnedValue>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

#[zbus::proxy(
    interface = "org.freedesktop.DBus.ObjectManager",
    default_service = "org.bluez",
    default_path = "/"
)]
trait ObjectManager {
    fn get_managed_objects(&self) -> zbus::Result<ManagedObjects>;
}

#[zbus::proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
    fn remove_device(&self, device: &ObjectPath<'_>) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_powered(&self, powered: bool) -> zbus::Result<()>;
}

#[zbus::proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device {
    fn pair(&self) -> zbus::Result<()>;
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_trusted(&self, trusted: bool) -> zbus::Result<()>;
}

/// This kernel's scan. BlueZ runs one scan per bus client and ends it when that client leaves the
/// bus, so the connection that started the scan is held here until the scan is stopped.
#[derive(Default)]
pub(super) struct Scan(Mutex<Option<Connection>>);

/// One `GetManagedObjects` answer: the adapter and the devices it knows, with all their properties.
struct Objects {
    adapter: OwnedObjectPath,
    enabled: bool,
    discovering: bool,
    devices: Vec<Known>,
}

struct Known {
    path: OwnedObjectPath,
    device: BluetoothDevice,
}

impl Objects {
    fn read(managed: ManagedObjects) -> Result<Self, DaemonError> {
        let (adapter, properties) = managed
            .iter()
            .filter_map(|(path, interfaces)| Some((path, interfaces.get(ADAPTER)?)))
            .min_by_key(|(path, _)| path.as_str())
            .ok_or_else(|| {
                failure(
                    "bluetooth_absent",
                    "This machine has no Bluetooth adapter.".to_owned(),
                )
            })?;
        let devices = managed
            .iter()
            .filter_map(|(path, interfaces)| {
                let device = interfaces.get(DEVICE)?;
                let owner = device
                    .get("Adapter")?
                    .downcast_ref::<ObjectPath<'_>>()
                    .ok()?;
                if owner.as_str() != adapter.as_str() {
                    return None;
                }
                // A device without an address cannot be named in a command.
                let address = text(device, "Address")?.to_owned();
                Some(Known {
                    path: path.clone(),
                    device: BluetoothDevice {
                        name: text(device, "Alias").unwrap_or(&address).to_owned(),
                        address,
                        kind: kind(text(device, "Icon")),
                        paired: flag(device, "Paired"),
                        connected: flag(device, "Connected"),
                        battery_percent: interfaces
                            .get(BATTERY)
                            .and_then(|battery| battery.get("Percentage"))
                            .and_then(|percent| percent.downcast_ref::<u8>().ok()),
                    },
                })
            })
            .collect();
        Ok(Self {
            enabled: flag(properties, "Powered"),
            discovering: flag(properties, "Discovering"),
            adapter: adapter.clone(),
            devices,
        })
    }

    fn device(&self, address: &str) -> Result<&Known, DaemonError> {
        self.devices
            .iter()
            .find(|known| known.device.address.eq_ignore_ascii_case(address))
            .ok_or_else(|| {
                failure(
                    "bluetooth_device_unknown",
                    format!("No Bluetooth device {address} is known. Scan and try again."),
                )
            })
    }

    fn state(self) -> BluetoothState {
        let mut devices: Vec<BluetoothDevice> =
            self.devices.into_iter().map(|known| known.device).collect();
        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then(b.paired.cmp(&a.paired))
                .then(a.name.cmp(&b.name))
                .then(a.address.cmp(&b.address))
        });
        BluetoothState {
            enabled: self.enabled,
            discovering: self.discovering,
            devices,
        }
    }
}

/// BlueZ names each device's kind with a freedesktop icon name.
fn kind(icon: Option<&str>) -> BluetoothDeviceKind {
    match icon {
        Some("audio-headset" | "audio-headphones" | "audio-card") => BluetoothDeviceKind::Audio,
        Some("input-keyboard") => BluetoothDeviceKind::Keyboard,
        Some("input-mouse" | "input-tablet") => BluetoothDeviceKind::Pointer,
        Some("phone") => BluetoothDeviceKind::Phone,
        Some("computer") => BluetoothDeviceKind::Computer,
        _ => BluetoothDeviceKind::Other,
    }
}

fn text<'p>(properties: &'p Properties, name: &str) -> Option<&'p str> {
    properties.get(name)?.downcast_ref::<&str>().ok()
}

fn flag(properties: &Properties, name: &str) -> bool {
    properties
        .get(name)
        .and_then(|value| value.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

pub(super) struct Bluetooth<'a> {
    bus: &'a Connection,
    scan: &'a Scan,
}

impl<'a> Bluetooth<'a> {
    pub(super) fn new(bus: &'a Connection, scan: &'a Scan) -> Self {
        Self { bus, scan }
    }

    pub(super) async fn run(
        &self,
        command: BluetoothCommand,
    ) -> Result<BluetoothState, DaemonError> {
        match command {
            BluetoothCommand::Status => self.status().await,
            BluetoothCommand::SetEnabled { enabled } => self.set_enabled(enabled).await,
            BluetoothCommand::SetDiscovering { on } => self.set_discovering(on).await,
            BluetoothCommand::Pair { address } => self.pair(&address).await,
            BluetoothCommand::Connect { address } => self.connect(&address).await,
            BluetoothCommand::Disconnect { address } => self.disconnect(&address).await,
            BluetoothCommand::Forget { address } => self.forget(&address).await,
        }
    }

    async fn status(&self) -> Result<BluetoothState, DaemonError> {
        Ok(self.objects().await?.state())
    }

    async fn set_enabled(&self, enabled: bool) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        adapter(self.bus, &objects.adapter)
            .await?
            .set_powered(enabled)
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn set_discovering(&self, on: bool) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        let mut held = self.scan.0.lock().await;
        if on {
            if !objects.enabled {
                return Err(failure(
                    "bluetooth_off",
                    "Bluetooth is off. Turn it on, then scan.".to_owned(),
                ));
            }
            let bus = held.get_or_insert_with(|| self.bus.clone());
            let started = adapter(bus, &objects.adapter)
                .await?
                .start_discovery()
                .await;
            match started {
                Ok(()) => {}
                // This kernel's scan already runs on the held connection.
                Err(error) if bluez_error(&error) == Some("InProgress") => {}
                Err(error) => {
                    *held = None;
                    return Err(refused(error));
                }
            }
        } else if let Some(bus) = held.take() {
            // Dropping the held connection ends this kernel's scan whatever BlueZ answers here
            // (an adapter turned off has already ended it); stopping first only makes the status
            // below show it at once.
            let _ = adapter(&bus, &objects.adapter)
                .await?
                .stop_discovery()
                .await;
        }
        drop(held);
        self.status().await
    }

    async fn pair(&self, address: &str) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        let known = objects.device(address)?;
        let device = device(self.bus, &known.path).await?;
        // BlueZ confirms the pairing through the phone shell's default agent; confirming through
        // a kernel-owned interaction comes in the next step.
        if !known.device.paired {
            device
                .pair()
                .await
                .map_err(|error| pairing_refused(error, &known.device.name))?;
        }
        device.set_trusted(true).await.map_err(refused)?;
        self.status().await
    }

    async fn connect(&self, address: &str) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        device(self.bus, &objects.device(address)?.path)
            .await?
            .connect()
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn disconnect(&self, address: &str) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        device(self.bus, &objects.device(address)?.path)
            .await?
            .disconnect()
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn forget(&self, address: &str) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        adapter(self.bus, &objects.adapter)
            .await?
            .remove_device(&objects.device(address)?.path)
            .await
            .map_err(refused)?;
        self.status().await
    }

    async fn objects(&self) -> Result<Objects, DaemonError> {
        let managed = ObjectManagerProxy::new(self.bus)
            .await
            .map_err(refused)?
            .get_managed_objects()
            .await
            .map_err(refused)?;
        Objects::read(managed)
    }
}

async fn adapter<'c>(
    bus: &'c Connection,
    path: &OwnedObjectPath,
) -> Result<AdapterProxy<'c>, DaemonError> {
    AdapterProxy::builder(bus)
        .path(path.clone())
        .map_err(refused)?
        .build()
        .await
        .map_err(refused)
}

async fn device<'c>(
    bus: &'c Connection,
    path: &OwnedObjectPath,
) -> Result<DeviceProxy<'c>, DaemonError> {
    DeviceProxy::builder(bus)
        .path(path.clone())
        .map_err(refused)?
        .build()
        .await
        .map_err(refused)
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

/// The name of a BlueZ refusal without its `org.bluez.Error.` prefix.
fn bluez_error(error: &zbus::Error) -> Option<&str> {
    match error {
        zbus::Error::MethodError(name, _, _) => name.as_str().strip_prefix(BLUEZ_ERROR),
        _ => None,
    }
}

/// A pairing the device refused or never answered means it was not ready to pair.
fn pairing_refused(error: zbus::Error, name: &str) -> DaemonError {
    match bluez_error(&error) {
        Some(
            "AuthenticationFailed"
            | "AuthenticationRejected"
            | "AuthenticationCanceled"
            | "AuthenticationTimeout",
        ) => failure(
            "bluetooth_pairing_failed",
            format!("Pairing with {name} failed. Put it in pairing mode and try again."),
        ),
        _ => refused(error),
    }
}

/// BlueZ's own refusal, named for the person; a bus policy refusal says how to grant access.
fn refused(error: zbus::Error) -> DaemonError {
    match &error {
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.DBus.Error.AccessDenied" =>
        {
            failure(
                "device_permission_denied",
                "This machine does not let Chariox use Bluetooth. Give the kernel's user Bluetooth access in the phone's BlueZ D-Bus policy (/usr/share/dbus-1/system.d/bluetooth.conf, usually the bluetooth group), then restart the kernel.".to_owned(),
            )
        }
        zbus::Error::MethodError(name, detail, _) if name.as_str().starts_with(BLUEZ_ERROR) => {
            failure(
                "bluetooth_refused",
                format!(
                    "Bluetooth refused: {}",
                    detail.as_deref().unwrap_or(name.as_str())
                ),
            )
        }
        _ => failure(
            "bluetooth_unavailable",
            format!("BlueZ does not answer ({error})."),
        ),
    }
}
