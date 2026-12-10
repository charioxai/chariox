//! Device services: a phone's system controls (Wi-Fi, Bluetooth, mobile data, sound, brightness,
//! battery, contacts) on the standard Linux services the desktop shell uses, so Chariox and the
//! phone's own apps always see the same state. Clients and agents reach them through one kernel
//! request (`LocalDaemonRequest::Device`).
use crate::error::DaemonError;
use crate::local::{DeviceArea, DeviceAreaStatus, DeviceAvailability, DeviceCommand, DeviceResult};
use std::path::PathBuf;
use zbus::{fdo::DBusProxy, names::BusName, Connection};

mod bluetooth;
#[cfg(test)]
mod bluetooth_tests;
mod mobile;
#[cfg(test)]
mod mobile_tests;
mod network;
#[cfg(test)]
mod network_tests;
#[cfg(test)]
mod test_bus;
#[cfg(test)]
mod tests;

/// Where this machine's buses and device files are. Tests point it at private buses.
#[derive(Debug, Clone)]
pub struct DeviceEnvironment {
    pub system_bus: BusAddress,
    pub session_bus: BusAddress,
    /// `/sys/class/backlight` on Linux.
    pub backlight_dir: PathBuf,
    /// The kernel user's `XDG_RUNTIME_DIR`, where PipeWire's socket lives.
    pub runtime_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum BusAddress {
    /// The machine's own system or session bus.
    Default,
    /// A bus at this D-Bus address (`unix:path=...`).
    At(String),
}

impl DeviceEnvironment {
    pub fn of_this_machine() -> Self {
        Self {
            system_bus: BusAddress::Default,
            session_bus: BusAddress::Default,
            backlight_dir: PathBuf::from("/sys/class/backlight"),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        }
    }
}

#[derive(Clone, Copy)]
enum Bus {
    System,
    Session,
}

pub struct DeviceServices {
    environment: DeviceEnvironment,
    bluetooth_scan: bluetooth::Scan,
}

/// The system service behind each bus-backed area: its bus name and the name a person knows.
const NETWORK: (&str, &str) = ("org.freedesktop.NetworkManager", "NetworkManager");
const BLUETOOTH: (&str, &str) = ("org.bluez", "BlueZ");
const MODEM: (&str, &str) = ("org.freedesktop.ModemManager1", "ModemManager");
const POWER: (&str, &str) = ("org.freedesktop.UPower", "UPower");
const LOGIND: &str = "org.freedesktop.login1";
const ADDRESS_BOOK: (&str, &str) = (
    "org.gnome.evolution.dataserver.AddressBook10",
    "evolution-data-server",
);

impl DeviceServices {
    pub fn new(environment: DeviceEnvironment) -> Self {
        Self {
            environment,
            bluetooth_scan: bluetooth::Scan::default(),
        }
    }

    pub async fn handle(&self, command: DeviceCommand) -> Result<DeviceResult, DaemonError> {
        match command {
            DeviceCommand::Areas => Ok(DeviceResult::Areas {
                areas: self.areas().await,
            }),
            DeviceCommand::Wifi(command) => {
                let system = self.system().await?;
                let wifi = network::Wifi::new(&system).run(command).await?;
                Ok(DeviceResult::Wifi { wifi })
            }
            DeviceCommand::Bluetooth(command) => {
                let system = self.system().await?;
                let bluetooth = bluetooth::Bluetooth::new(&system, &self.bluetooth_scan)
                    .run(command)
                    .await?;
                Ok(DeviceResult::Bluetooth { bluetooth })
            }
            DeviceCommand::Mobile(command) => {
                let system = self.system().await?;
                let mobile = mobile::Mobile::new(&system).run(command).await?;
                Ok(DeviceResult::Mobile { mobile })
            }
        }
    }

    async fn system(&self) -> Result<Connection, DaemonError> {
        self.connect(Bus::System)
            .await
            .map_err(|message| DaemonError::MachineRequest {
                code: "device_bus_unavailable".into(),
                message,
            })
    }

    async fn areas(&self) -> Vec<DeviceAreaStatus> {
        let system = self.bus(Bus::System).await;
        let session = self.bus(Bus::Session).await;
        let mut areas = Vec::with_capacity(DeviceArea::ALL.len());
        for area in DeviceArea::ALL {
            let availability = match area {
                DeviceArea::Network => running(&system, NETWORK).await,
                DeviceArea::Bluetooth => running(&system, BLUETOOTH).await,
                DeviceArea::Modem => running(&system, MODEM).await,
                DeviceArea::Power => running(&system, POWER).await,
                DeviceArea::Display => self.display(&system).await,
                DeviceArea::Sound => self.sound(),
                DeviceArea::Contacts => installed(&session, ADDRESS_BOOK).await,
            };
            areas.push(DeviceAreaStatus { area, availability });
        }
        areas
    }

    async fn display(&self, system: &Result<DBusProxy<'static>, String>) -> DeviceAvailability {
        let panel = std::fs::read_dir(&self.environment.backlight_dir)
            .ok()
            .and_then(|entries| entries.flatten().map(|entry| entry.file_name()).min());
        let Some(panel) = panel else {
            return absent("This machine has no screen backlight.");
        };
        match running(system, (LOGIND, "logind")).await {
            DeviceAvailability::Available { .. } => DeviceAvailability::Available {
                service: format!("logind backlight {}", panel.to_string_lossy()),
            },
            missing => missing,
        }
    }

    fn sound(&self) -> DeviceAvailability {
        let socket = self
            .environment
            .runtime_dir
            .as_ref()
            .map(|dir| dir.join("pipewire-0"));
        match socket {
            Some(socket) if socket.exists() => DeviceAvailability::Available {
                service: "PipeWire".into(),
            },
            _ => absent("PipeWire is not running for this kernel's user."),
        }
    }

    async fn bus(&self, bus: Bus) -> Result<DBusProxy<'static>, String> {
        let label = match bus {
            Bus::System => "system",
            Bus::Session => "session",
        };
        let connection = self.connect(bus).await?;
        DBusProxy::new(&connection)
            .await
            .map_err(|error| format!("The D-Bus {label} bus does not answer ({error})."))
    }

    async fn connect(&self, bus: Bus) -> Result<Connection, String> {
        let (address, label) = match bus {
            Bus::System => (&self.environment.system_bus, "system"),
            Bus::Session => (&self.environment.session_bus, "session"),
        };
        let connection = match (address, bus) {
            (BusAddress::Default, Bus::System) => Connection::system().await,
            (BusAddress::Default, Bus::Session) => Connection::session().await,
            (BusAddress::At(address), _) => {
                match zbus::connection::Builder::address(address.as_str()) {
                    Ok(builder) => builder.build().await,
                    Err(error) => Err(error),
                }
            }
        }
        .map_err(|error| format!("This machine has no D-Bus {label} bus ({error})."))?;
        Ok(connection)
    }
}

fn absent(reason: impl Into<String>) -> DeviceAvailability {
    DeviceAvailability::Absent {
        reason: reason.into(),
    }
}

/// A system service counts only while it runs: a stopped NetworkManager controls nothing.
async fn running(
    bus: &Result<DBusProxy<'static>, String>,
    (name, service): (&str, &str),
) -> DeviceAvailability {
    let bus = match bus {
        Ok(bus) => bus,
        Err(reason) => return absent(reason.clone()),
    };
    match bus.name_has_owner(bus_name(name)).await {
        Ok(true) => DeviceAvailability::Available {
            service: service.into(),
        },
        Ok(false) => absent(format!("{service} is not running on this machine.")),
        Err(error) => absent(format!(
            "Could not ask D-Bus whether {service} runs ({error})."
        )),
    }
}

/// A session service started on demand counts once it is installed, running or not.
async fn installed(
    bus: &Result<DBusProxy<'static>, String>,
    (name, service): (&str, &str),
) -> DeviceAvailability {
    let bus = match bus {
        Ok(bus) => bus,
        Err(reason) => return absent(reason.clone()),
    };
    let could_not_ask =
        |error: zbus::fdo::Error| absent(format!("Could not ask D-Bus for {service} ({error})."));
    match bus.name_has_owner(bus_name(name)).await {
        Ok(true) => {
            return DeviceAvailability::Available {
                service: service.into(),
            }
        }
        Ok(false) => {}
        Err(error) => return could_not_ask(error),
    }
    match bus.list_activatable_names().await {
        Ok(names) if names.iter().any(|candidate| candidate.as_str() == name) => {
            DeviceAvailability::Available {
                service: service.into(),
            }
        }
        Ok(_) => absent(format!(
            "{service} is not installed for this kernel's user."
        )),
        Err(error) => could_not_ask(error),
    }
}

fn bus_name(name: &str) -> BusName<'_> {
    BusName::try_from(name).expect("device service bus names are valid constants")
}
