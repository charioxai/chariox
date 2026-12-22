//! Bluetooth through BlueZ, the service the phone shell's own Bluetooth panel uses: the same
//! switch, the same scan and the same paired devices.
use super::signals::{Place, Watched};
use super::{
    error_name, log_debug, log_warn, refusal_name, timed_out, uncached, DeviceEnvironment,
    PairingAnswer, PairingAsk, PairingAsker, PairingQuestion,
};
use crate::error::DaemonError;
use crate::local::{BluetoothCommand, BluetoothDevice, BluetoothDeviceKind, BluetoothState};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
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

#[zbus::proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn unregister_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[zbus::proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device {
    fn pair(&self) -> zbus::Result<()>;
    fn cancel_pairing(&self) -> zbus::Result<()>;
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_trusted(&self, trusted: bool) -> zbus::Result<()>;
}

/// Each device says when it connects and disconnects; BlueZ adds a device when it is first seen
/// and removes one that is forgotten.
pub(super) const WATCHED: Watched = Watched {
    service: super::BLUETOOTH,
    objects: Place::Under("/org/bluez"),
    properties: &[(DEVICE, &["Connected"])],
    levels: &[],
    signals: &[],
    object_manager: Some("/"),
};

/// What the Bluetooth panel shows: the switch, the scan, and each device with its name, its
/// kind, whether it is paired and connected, and its battery. A scan reports the signal
/// strength of every device in range all the time; the panel shows none of it.
pub(super) const PANEL: &[Watched] = &[Watched {
    service: super::BLUETOOTH,
    objects: Place::Under("/org/bluez"),
    properties: &[
        (ADAPTER, &["Discovering", "Powered"]),
        (DEVICE, &["Alias", "Connected", "Icon", "Name", "Paired"]),
        (BATTERY, &["Percentage"]),
    ],
    levels: &[],
    signals: &[],
    object_manager: Some("/"),
}];

/// The connected devices now, each as its address and its name; `None` on a machine without an
/// adapter and while BlueZ does not answer.
pub(super) async fn connected(bus: &Connection) -> Option<Vec<(String, String)>> {
    let managed = ObjectManagerProxy::new(bus)
        .await
        .ok()?
        .get_managed_objects()
        .await
        .map_err(|error| {
            log_debug(
                "BlueZ does not say what is connected",
                serde_json::json!({"error": error_name(&error)}),
            );
        })
        .ok()?;
    let objects = Objects::read(managed).ok()?;
    Some(
        objects
            .devices
            .into_iter()
            .filter(|known| known.device.connected)
            .map(|known| (known.device.address, known.device.name))
            .collect(),
    )
}

/// This kernel's scan. BlueZ runs one scan per bus client and ends it when that client leaves the
/// bus, so the connection that started the scan is held here until the scan is stopped or its
/// time is up. The lock guards only this state and is never held across a call to BlueZ.
pub(super) struct Scan {
    lasts: Duration,
    state: Arc<Mutex<ScanState>>,
}

#[derive(Default)]
struct ScanState {
    held: Option<HeldScan>,
    /// Counts the holds, so a timer ends only the hold it was started for.
    holds: u64,
}

struct HeldScan {
    bus: Connection,
    timer: tokio::task::JoinHandle<()>,
}

impl Scan {
    pub(super) fn lasting(lasts: Duration) -> Self {
        Self {
            lasts,
            state: Arc::default(),
        }
    }

    fn locked(state: &Mutex<ScanState>) -> MutexGuard<'_, ScanState> {
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The connection the running scan is held on.
    fn bus(&self) -> Option<Connection> {
        let state = Self::locked(&self.state);
        state.held.as_ref().map(|held| held.bus.clone())
    }

    /// Holds `bus`, on which BlueZ just started or confirmed the scan, for the scan's full time
    /// from now. When the time is up the connection is dropped, which ends the scan in BlueZ.
    fn hold(&self, bus: Connection) {
        let mut state = Self::locked(&self.state);
        state.holds += 1;
        let hold = state.holds;
        let shared = Arc::clone(&self.state);
        let lasts = self.lasts;
        let timer = tokio::spawn(async move {
            tokio::time::sleep(lasts).await;
            let mut state = Self::locked(&shared);
            if state.holds == hold {
                state.held = None;
            }
        });
        if let Some(previous) = state.held.replace(HeldScan { bus, timer }) {
            previous.timer.abort();
        }
    }

    /// Stops holding the scan and hands back its connection, on which it can be stopped at once.
    fn release(&self) -> Option<Connection> {
        let held = Self::locked(&self.state).held.take()?;
        held.timer.abort();
        Some(held.bus)
    }
}

/// One `GetManagedObjects` answer: the adapter and the devices it knows, with all their properties.
struct Objects {
    adapter: OwnedObjectPath,
    enabled: bool,
    discovering: bool,
    devices: Vec<Known>,
}

struct Known {
    path: OwnedObjectPath,
    /// The device told its name. The many beacons and tags in range never do.
    named: bool,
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
                    named: text(device, "Name").is_some(),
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

    /// The person's devices and the ones they can pick: a nameless device shows only once paired.
    fn state(self) -> BluetoothState {
        let mut devices: Vec<BluetoothDevice> = self
            .devices
            .into_iter()
            .filter(|known| known.named || known.device.paired)
            .map(|known| known.device)
            .collect();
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

/// What the radio switch (rfkill) does to this machine's Bluetooth radios.
enum RadioBlock {
    None,
    /// Switched off in software, as the phone shell's Bluetooth switch does. Chariox can lift it.
    Soft,
    /// Held off below the software switch; only the person can lift it.
    Hard,
}

pub(super) struct Bluetooth<'a> {
    bus: &'a Connection,
    scan: &'a Scan,
    environment: &'a DeviceEnvironment,
}

impl<'a> Bluetooth<'a> {
    pub(super) fn new(
        bus: &'a Connection,
        scan: &'a Scan,
        environment: &'a DeviceEnvironment,
    ) -> Self {
        Self {
            bus,
            scan,
            environment,
        }
    }

    pub(super) async fn run(
        &self,
        command: BluetoothCommand,
        pairing: Option<PairingAsker>,
    ) -> Result<BluetoothState, DaemonError> {
        match command {
            BluetoothCommand::Status => self.status().await,
            BluetoothCommand::SetEnabled { enabled } => self.set_enabled(enabled).await,
            BluetoothCommand::SetDiscovering { on } => self.set_discovering(on).await,
            BluetoothCommand::Pair { address } => self.pair(&address, pairing).await,
            BluetoothCommand::Connect { address } => self.connect(&address).await,
            BluetoothCommand::Disconnect { address } => self.disconnect(&address).await,
            BluetoothCommand::Forget { address } => self.forget(&address).await,
        }
    }

    async fn status(&self) -> Result<BluetoothState, DaemonError> {
        Ok(self.objects().await?.state())
    }

    /// The phone shell switches Bluetooth off with the radio switch (rfkill), and BlueZ cannot
    /// power a blocked radio. Its refusal does not say so (BlueZ 5.82 answers a plain `Failed`),
    /// so the switch itself is read. Switching on lifts the shell's block; switching off leaves
    /// the switch alone, as BlueZ's own switch does.
    async fn set_enabled(&self, enabled: bool) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        let adapter = adapter(self.bus, &objects.adapter).await?;
        if enabled {
            match self.radio_block() {
                RadioBlock::None => adapter.set_powered(true).await.map_err(refused)?,
                RadioBlock::Soft => {
                    self.unblock_radio()?;
                    self.power_unblocked(&adapter).await?;
                }
                RadioBlock::Hard => {
                    return Err(failure(
                        "bluetooth_blocked",
                        "Bluetooth is blocked by airplane mode or a hardware switch. Turn that off, then turn Bluetooth on.".to_owned(),
                    ));
                }
            }
        } else {
            adapter.set_powered(false).await.map_err(refused)?;
        }
        self.status().await
    }

    /// Reads the switch of every radio of the Bluetooth type: `type`, `soft` and `hard` in each
    /// radio's directory. A machine without that directory has no radio switch to block anything.
    fn radio_block(&self) -> RadioBlock {
        let Ok(radios) = std::fs::read_dir(&self.environment.rfkill_dir) else {
            return RadioBlock::None;
        };
        let mut block = RadioBlock::None;
        for radio in radios.flatten() {
            let says = |file: &str, value: &str| {
                std::fs::read_to_string(radio.path().join(file))
                    .is_ok_and(|text| text.trim_end() == value)
            };
            if !says("type", "bluetooth") {
                continue;
            }
            if says("hard", "1") {
                return RadioBlock::Hard;
            }
            if says("soft", "1") {
                block = RadioBlock::Soft;
            }
        }
        block
    }

    /// Powers the adapter of a radio whose block was just lifted. BlueZ brings the adapter back
    /// in that moment and refuses meanwhile, so this asks again until BlueZ accepts or the time
    /// for that is up; its last refusal is then the answer.
    async fn power_unblocked(&self, adapter: &AdapterProxy<'_>) -> Result<(), DaemonError> {
        const ASKS_EVERY: Duration = Duration::from_millis(200);
        let give_up = tokio::time::Instant::now() + self.environment.waits.bluetooth_unblock;
        loop {
            match adapter.set_powered(true).await {
                Ok(()) => return Ok(()),
                Err(error) if tokio::time::Instant::now() + ASKS_EVERY > give_up => {
                    return Err(refused(error));
                }
                Err(error) => {
                    log_debug(
                        "BlueZ does not power the unblocked radio yet",
                        serde_json::json!({"error": error.to_string()}),
                    );
                    tokio::time::sleep(ASKS_EVERY).await;
                }
            }
        }
    }

    /// Lifts the soft block from the Bluetooth radios, as the phone shell's switch does: one
    /// `struct rfkill_event { u32 idx; u8 type; u8 op; u8 soft; u8 hard; }` written to the
    /// rfkill device, changing every radio of the Bluetooth type to not blocked.
    fn unblock_radio(&self) -> Result<(), DaemonError> {
        const RFKILL_TYPE_BLUETOOTH: u8 = 2;
        const RFKILL_OP_CHANGE_ALL: u8 = 3;
        const NOT_BLOCKED: u8 = 0;
        let event = [
            0,
            0,
            0,
            0,
            RFKILL_TYPE_BLUETOOTH,
            RFKILL_OP_CHANGE_ALL,
            NOT_BLOCKED,
            0,
        ];
        std::fs::OpenOptions::new()
            .write(true)
            .open(&self.environment.rfkill)
            .and_then(|mut rfkill| rfkill.write_all(&event))
            .map_err(|error| {
                log_warn(
                    "could not lift the Bluetooth radio block",
                    serde_json::json!({"error": error.to_string()}),
                );
                failure(
                    "bluetooth_blocked",
                    "Bluetooth is switched off at the phone's radio switch, and this machine does not let Chariox switch it back. Turn Bluetooth on in the phone's own settings.".to_owned(),
                )
            })
    }

    async fn set_discovering(&self, on: bool) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        if on {
            if !objects.enabled {
                return Err(failure(
                    "bluetooth_off",
                    "Bluetooth is off. Turn it on, then scan.".to_owned(),
                ));
            }
            // A running scan stays on its own dedicated bus connection (never the pooled RPC
            // connection in `BusPool`), so dropping the held connection when the scan stops or
            // times out actually leaves the bus and makes BlueZ end discovery; asking again
            // reuses that scanner connection and gives it its full time again.
            let bus = match self.scan.bus() {
                Some(bus) => bus,
                None => self
                    .environment
                    .connect(super::Bus::System, self.environment.waits.call)
                    .await
                    .map_err(|message| DaemonError::MachineRequest {
                        code: "device_bus_unavailable".into(),
                        message,
                    })?,
            };
            let started = adapter(&bus, &objects.adapter)
                .await?
                .start_discovery()
                .await;
            match started {
                Ok(()) => {}
                // This kernel's scan already runs on the held connection.
                Err(error) if bluez_error(&error).as_deref() == Some("InProgress") => {}
                Err(error) => return Err(refused(error)),
            }
            self.scan.hold(bus);
        } else if let Some(bus) = self.scan.release() {
            // Dropping the held connection ends this kernel's scan whatever BlueZ answers here
            // (an adapter turned off has already ended it); stopping first only makes the status
            // below show it at once.
            let _ = adapter(&bus, &objects.adapter)
                .await?
                .stop_discovery()
                .await;
        }
        self.status().await
    }

    /// Pairs through the kernel's own agent, which asks the person whatever BlueZ asks. The
    /// device is trusted only once BlueZ has paired it, so never before the person said yes to
    /// every question of the pairing.
    async fn pair(
        &self,
        address: &str,
        pairing: Option<PairingAsker>,
    ) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        let known = objects.device(address)?;
        let name = &known.device.name;
        let device = device(self.bus, &known.path).await?;
        if !known.device.paired {
            let agent = Agent::serve(self.bus, &known.path, name, pairing).await?;
            let paired = device.pair().await;
            match (paired, agent.end(self.bus).await) {
                (Ok(()), _) => {}
                // The person said no: nothing went wrong.
                (Err(_), Ended::Declined) => return self.status().await,
                (Err(_), Ended::Unanswered) => return Err(unconfirmed(name)),
                (Err(error), Ended::Answered) => return Err(pairing_refused(error, name)),
            }
        }
        device.set_trusted(true).await.map_err(refused)?;
        self.status().await
    }

    async fn connect(&self, address: &str) -> Result<BluetoothState, DaemonError> {
        let objects = self.objects().await?;
        let known = objects.device(address)?;
        device(self.bus, &known.path)
            .await?
            .connect()
            .await
            .map_err(|error| link_refused(error, &known.device.name))?;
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

    pub(super) async fn powered(&self) -> Result<bool, DaemonError> {
        Ok(self.objects().await?.enabled)
    }

    /// Airplane mode must leave rfkill alone. Blocking a phone's controller can remove it
    /// from BlueZ until the person restarts the phone.
    pub(super) async fn power_adapter(&self, powered: bool) -> Result<(), DaemonError> {
        let objects = self.objects().await?;
        adapter(self.bus, &objects.adapter)
            .await?
            .set_powered(powered)
            .await
            .map_err(refused)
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
    uncached(
        AdapterProxy::builder(bus)
            .path(path.clone())
            .map_err(refused)?,
    )
    .await
    .map_err(refused)
}

async fn device<'c>(
    bus: &'c Connection,
    path: &OwnedObjectPath,
) -> Result<DeviceProxy<'c>, DaemonError> {
    uncached(
        DeviceProxy::builder(bus)
            .path(path.clone())
            .map_err(refused)?,
    )
    .await
    .map_err(refused)
}

/// Where the kernel's agent answers BlueZ, on the connection that asks for one pairing.
const AGENT_PATH: &str = "/ai/chariox/bluetooth/agent";
/// The person's clients show a code and take one typed.
const AGENT_CAPABILITY: &str = "KeyboardDisplay";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentRefusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

fn rejected() -> AgentRefusal {
    AgentRefusal::Rejected("Rejected".into())
}

fn canceled() -> AgentRefusal {
    AgentRefusal::Canceled("Canceled".into())
}

/// How the questions of one pairing ended.
#[derive(Default)]
struct Asked {
    declined: AtomicBool,
    unanswered: AtomicBool,
    /// The question on screen; aborting it withdraws it from every client.
    open: Mutex<Option<tokio::task::AbortHandle>>,
    /// The code shown to type on the device: BlueZ shows it again for each key typed.
    shown: Mutex<Option<String>>,
}

impl Asked {
    fn replace_open(&self, next: Option<tokio::task::AbortHandle>) {
        let previous = std::mem::replace(
            &mut *self.open.lock().unwrap_or_else(PoisonError::into_inner),
            next,
        );
        if let Some(previous) = previous {
            previous.abort();
        }
    }
}

enum Ended {
    Answered,
    Declined,
    Unanswered,
}

/// The kernel's BlueZ agent for one pairing. BlueZ hands a pairing to the agent of the bus
/// client that asked for it, and to the default agent only when that client has none. So the
/// kernel registers its agent on the connection that asks for the pairing and never asks to be
/// the default: a phone shell's own agent keeps the pairings it starts and those other devices
/// start, and no two agents answer the same pairing.
struct Agent {
    device: OwnedObjectPath,
    name: String,
    asker: Option<PairingAsker>,
    bus: Connection,
    asked: Arc<Asked>,
}

/// The served agent, ended once the pairing is.
struct ServedAgent {
    asked: Arc<Asked>,
}

impl Agent {
    async fn serve(
        bus: &Connection,
        device: &OwnedObjectPath,
        name: &str,
        asker: Option<PairingAsker>,
    ) -> Result<ServedAgent, DaemonError> {
        let asked = Arc::new(Asked::default());
        let agent = Self {
            device: device.clone(),
            name: name.to_owned(),
            asker,
            bus: bus.clone(),
            asked: asked.clone(),
        };
        let path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        bus.object_server()
            .at(&path, agent)
            .await
            .map_err(refused)?;
        let registered = async {
            AgentManagerProxy::new(bus)
                .await?
                .register_agent(&path, AGENT_CAPABILITY)
                .await
        };
        if let Err(error) = registered.await {
            let _ = bus.object_server().remove::<Self, _>(&path).await;
            return Err(refused(error));
        }
        Ok(ServedAgent { asked })
    }

    /// Asks the person and waits for the answer. BlueZ cancelling the question withdraws it.
    async fn ask(
        &self,
        device: &OwnedObjectPath,
        ask: PairingAsk,
    ) -> Result<Option<String>, AgentRefusal> {
        // Only the device this pairing is for, and only while someone can answer.
        let Some(asker) = self.asker.clone().filter(|_| *device == self.device) else {
            return Err(rejected());
        };
        let question = asker(PairingQuestion {
            device: self.name.clone(),
            ask,
        });
        let task = tokio::spawn(question);
        self.asked.replace_open(Some(task.abort_handle()));
        match task.await {
            Ok(PairingAnswer::Pair(code)) => Ok(code),
            Ok(PairingAnswer::DoNotPair) => {
                self.asked.declined.store(true, Ordering::SeqCst);
                Err(rejected())
            }
            Ok(PairingAnswer::Unanswered) => {
                self.asked.unanswered.store(true, Ordering::SeqCst);
                Err(canceled())
            }
            Err(_) => Err(canceled()),
        }
    }

    /// Shows a code to type on the device. BlueZ waits for the device, not for this; the person
    /// can still stop the pairing from the question.
    fn show(&self, asked_for: &OwnedObjectPath, code: String) -> Result<(), AgentRefusal> {
        let Some(asker) = self.asker.clone().filter(|_| *asked_for == self.device) else {
            return Err(rejected());
        };
        let mut shown = self
            .asked
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if shown.as_deref() == Some(code.as_str()) {
            return Ok(());
        }
        let question = asker(PairingQuestion {
            device: self.name.clone(),
            ask: PairingAsk::TypeOnDevice(code.clone()),
        });
        let asked = self.asked.clone();
        let bus = self.bus.clone();
        let path = self.device.clone();
        let task = tokio::spawn(async move {
            // A no, or the card running out of time, ends the pairing with the card: the code
            // is no longer on screen to type.
            match question.await {
                PairingAnswer::Pair(_) => return,
                PairingAnswer::DoNotPair => asked.declined.store(true, Ordering::SeqCst),
                PairingAnswer::Unanswered => asked.unanswered.store(true, Ordering::SeqCst),
            }
            if let Ok(device) = device(&bus, &path).await {
                let _ = device.cancel_pairing().await;
            }
        });
        self.asked.replace_open(Some(task.abort_handle()));
        *shown = Some(code);
        Ok(())
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {
        self.asked.replace_open(None);
    }

    async fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, AgentRefusal> {
        match self.ask(&device, PairingAsk::EnterCode).await? {
            Some(code) if (1..=16).contains(&code.trim().len()) => Ok(code.trim().to_owned()),
            _ => Err(rejected()),
        }
    }

    fn display_pin_code(
        &self,
        device: OwnedObjectPath,
        pincode: String,
    ) -> Result<(), AgentRefusal> {
        self.show(&device, pincode)
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, AgentRefusal> {
        let code = self.ask(&device, PairingAsk::EnterCode).await?;
        code.as_deref()
            .map(str::trim)
            .filter(|code| {
                (1..=6).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_digit())
            })
            .and_then(|code| code.parse().ok())
            .ok_or_else(rejected)
    }

    fn display_passkey(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
        _entered: u16,
    ) -> Result<(), AgentRefusal> {
        self.show(&device, format!("{passkey:06}"))
    }

    async fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), AgentRefusal> {
        self.ask(&device, PairingAsk::Compare(format!("{passkey:06}")))
            .await
            .map(drop)
    }

    async fn request_authorization(&self, device: OwnedObjectPath) -> Result<(), AgentRefusal> {
        self.ask(&device, PairingAsk::Pair).await.map(drop)
    }

    /// Only the default agent is asked for services; this one never is.
    fn authorize_service(
        &self,
        _device: OwnedObjectPath,
        _uuid: String,
    ) -> Result<(), AgentRefusal> {
        Err(rejected())
    }

    fn cancel(&self) {
        self.asked.replace_open(None);
    }
}

impl ServedAgent {
    /// Withdraws a question still on screen and leaves BlueZ.
    async fn end(self, bus: &Connection) -> Ended {
        self.asked.replace_open(None);
        let path = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        if let Ok(manager) = AgentManagerProxy::new(bus).await {
            let _ = manager.unregister_agent(&path).await;
        }
        let _ = bus.object_server().remove::<Agent, _>(&path).await;
        if self.asked.declined.load(Ordering::SeqCst) {
            Ended::Declined
        } else if self.asked.unanswered.load(Ordering::SeqCst) {
            Ended::Unanswered
        } else {
            Ended::Answered
        }
    }
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

/// The name of a BlueZ refusal without its `org.bluez.Error.` prefix.
fn bluez_error(error: &zbus::Error) -> Option<String> {
    Some(refusal_name(error)?.strip_prefix(BLUEZ_ERROR)?.to_owned())
}

fn unconfirmed(name: &str) -> DaemonError {
    failure(
        "bluetooth_pairing_timeout",
        format!("Pairing with {name} was not confirmed in time. Put it in pairing mode, pair again, and confirm on the device and on the phone's screen."),
    )
}

/// Why a pairing did not happen. The device and the phone settle a pairing between them, with
/// the person answering the pairing's card, so the advice follows who said no.
fn pairing_refused(error: zbus::Error, name: &str) -> DaemonError {
    let unconfirmed = || unconfirmed(name);
    if timed_out(&error) {
        return unconfirmed();
    }
    match bluez_error(&error).as_deref() {
        Some("AuthenticationFailed" | "AuthenticationRejected") => failure(
            "bluetooth_pairing_failed",
            format!("{name} and the phone did not agree on the pairing. If either shows a code, check it is the same on both and confirm it, or type the device's code on the phone, then pair again."),
        ),
        Some("AuthenticationCanceled" | "AuthenticationTimeout") => unconfirmed(),
        _ => link_refused(error, name),
    }
}

/// Why a pairing or a connection did not reach the device: it is off or out of range when
/// BlueZ's attempt to reach it failed or ran out of time.
fn link_refused(error: zbus::Error, name: &str) -> DaemonError {
    let unreachable = match &error {
        zbus::Error::MethodError(refusal, detail, _) => {
            match refusal.as_str().strip_prefix(BLUEZ_ERROR) {
                Some("ConnectionAttemptFailed") => true,
                // BlueZ names a failed connection attempt only in the detail of its `Failed`.
                Some("Failed") => detail.as_deref().is_some_and(|detail| {
                    detail.contains("page-timeout") || detail.contains("Host is down")
                }),
                _ => false,
            }
        }
        error => timed_out(error),
    };
    if unreachable {
        failure(
            "bluetooth_device_unreachable",
            format!("{name} does not answer. Turn the device on and bring it closer."),
        )
    } else {
        refused(error)
    }
}

/// BlueZ's refusal in plain words: a bus policy refusal says how to grant access, and what BlueZ
/// itself said goes to the log.
fn refused(error: zbus::Error) -> DaemonError {
    if timed_out(&error) {
        return failure(
            "bluetooth_unavailable",
            "BlueZ did not answer in time. Try again.".to_owned(),
        );
    }
    match refusal_name(&error).as_deref() {
        Some("org.freedesktop.DBus.Error.AccessDenied") => failure(
            "device_permission_denied",
            "This machine does not let Chariox use Bluetooth. Add the kernel's user to the group BlueZ lets on the system bus (usually bluetooth), then restart the kernel.".to_owned(),
        ),
        Some(name) if name.starts_with(BLUEZ_ERROR) => {
            log_warn(
                "BlueZ refused a Bluetooth request",
                serde_json::json!({"error": error.to_string()}),
            );
            failure(
                "bluetooth_refused",
                "BlueZ refused that; its reason is in the kernel's log. Try again.".to_owned(),
            )
        }
        _ => {
            log_warn(
                "BlueZ does not answer a Bluetooth request",
                serde_json::json!({"error": error.to_string()}),
            );
            failure(
                "bluetooth_unavailable",
                "BlueZ does not answer. Check that it runs on this machine, then try again."
                    .to_owned(),
            )
        }
    }
}
