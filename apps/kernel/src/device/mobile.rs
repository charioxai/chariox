//! Mobile data and the SIM through the services the phone shell uses: ModemManager for the modem,
//! its SIM and the network it is on, NetworkManager for the mobile data connection, so the shell's
//! data switch and this one are the same switch.
use super::refusals::{self, Spoken};
use super::signals::{Place, Watched};
use super::{log_warn, refusal_name, timed_out};
use crate::error::DaemonError;
use crate::local::{
    MobileAccessTechnology, MobileCommand, MobileRegistration, MobileState, SimPin, SimPuk,
    SimState,
};
use std::collections::HashMap;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::Connection;

const MODEM_MANAGER: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
const MODEM_SILENCE: &str = "ModemManager did not answer in time. Try again.";
const MODEM_MANAGER_ERROR: &str = "org.freedesktop.ModemManager1.Error.";
const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
const NETWORK_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE_TYPE_MODEM: u32 = 8;
const DEVICE_STATE_ACTIVATED: u32 = 100;
// MMModemLock.
const LOCK_SIM_PIN: u32 = 2;
const LOCK_SIM_PIN2: u32 = 3;
const LOCK_SIM_PUK: u32 = 4;
const LOCK_SIM_PUK2: u32 = 5;
const RETRIES_UNKNOWN: u32 = 999;
// MMModem3gppPacketServiceState.
const PACKET_SERVICE_DETACHED: u32 = 1;
// MMModemStateFailedReason.
const FAILED_SIM_MISSING: u32 = 2;
/// NetworkManager's route priority of the mobile connection: above its Wi-Fi (600), so Wi-Fi keeps the default
/// route and mobile data carries the traffic only when Wi-Fi cannot (the lowest metric wins).
const DATA_ROUTE_METRIC: i64 = 1100;
// MMModemAccessTechnology bits, grouped by generation.
const TECH_5G: u32 = 1 << 15;
const TECH_4G: u32 = (1 << 14) | (1 << 16) | (1 << 17);
const TECH_3G: u32 = (0b11111 << 5) | (0b111 << 11);
const TECH_2G: u32 = (0b1111 << 1) | (1 << 10);

type Properties = HashMap<String, OwnedValue>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;
type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

#[zbus::proxy(
    interface = "org.freedesktop.DBus.ObjectManager",
    default_service = "org.freedesktop.ModemManager1",
    default_path = "/org/freedesktop/ModemManager1"
)]
trait ModemObjects {
    fn get_managed_objects(&self) -> zbus::Result<ManagedObjects>;
}

#[zbus::proxy(
    interface = "org.freedesktop.ModemManager1.Sim",
    default_service = "org.freedesktop.ModemManager1"
)]
trait Sim {
    fn send_pin(&self, pin: &str) -> zbus::Result<()>;
    fn send_puk(&self, puk: &str, pin: &str) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection(
        &self,
        connection: HashMap<&str, HashMap<&str, Value<'_>>>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    #[zbus(property)]
    fn wwan_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wwan_enabled(&self, enabled: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Device {
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    /// For a modem, the ModemManager object path of the modem.
    #[zbus(property)]
    fn udi(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn interface(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings"
)]
trait Settings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn add_connection(
        &self,
        connection: HashMap<&str, HashMap<&str, Value<'_>>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager"
)]
trait SavedConnection {
    fn get_settings(&self) -> zbus::Result<SettingsMap>;
    fn update(&self, properties: &SettingsMap) -> zbus::Result<()>;
}

/// The modem as one `GetManagedObjects` answer shows it.
struct Modem {
    path: OwnedObjectPath,
    /// Set whenever `sim` is not `Missing`.
    sim_path: Option<OwnedObjectPath>,
    sim: SimState,
    own_number: Option<String>,
    operator: Option<String>,
    registration: MobileRegistration,
    access_technology: Option<MobileAccessTechnology>,
    signal_percent: u8,
    /// The network carries no mobile data for this modem now, as during a call on a network without voice over LTE.
    data_detached: bool,
}

impl Modem {
    fn read(managed: ManagedObjects) -> Result<Self, DaemonError> {
        let (path, interfaces) = managed
            .into_iter()
            .filter(|(_, interfaces)| interfaces.contains_key(MODEM))
            .min_by(|(a_path, a_ifaces), (b_path, b_ifaces)| {
                modem_rank(a_path, &a_ifaces[MODEM]).cmp(&modem_rank(b_path, &b_ifaces[MODEM]))
            })
            .ok_or_else(|| {
                failure(
                    "mobile_absent",
                    "This machine has no mobile modem.".to_owned(),
                )
            })?;
        let modem = &interfaces[MODEM];
        let sim_path = modem
            .get("Sim")
            .and_then(|sim| sim.downcast_ref::<ObjectPath<'_>>().ok())
            .filter(|sim| sim.as_str() != "/")
            .map(OwnedObjectPath::from);
        let sim = if sim_path.is_none() || number(modem, "StateFailedReason") == FAILED_SIM_MISSING
        {
            SimState::Missing
        } else {
            sim_state(modem)
        };
        // A modem may retain the last reported numbers while the SIM is locked or absent.
        let own_number = if sim == SimState::Ready {
            modem
                .get("OwnNumbers")
                .and_then(|value| value.try_clone().ok())
                .and_then(|value| Vec::<String>::try_from(value).ok())
                .and_then(|numbers| {
                    numbers
                        .iter()
                        .map(|number| number.trim())
                        .find(|number| !number.is_empty())
                        .map(str::to_owned)
                })
        } else {
            None
        };
        // The 3GPP interface appears once the SIM is unlocked and the modem is up.
        let network = interfaces.get(MODEM_3GPP);
        let operator = network
            .and_then(|network| network.get("OperatorName"))
            .and_then(|name| name.downcast_ref::<&str>().ok())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let registration = network.map_or(MobileRegistration::None, |network| {
            registration(number(network, "RegistrationState"))
        });
        let signal_percent = modem
            .get("SignalQuality")
            .and_then(|quality| quality.try_clone().ok())
            .and_then(|quality| <(u32, bool)>::try_from(quality).ok())
            .map_or(0, |(percent, _recent)| percent.min(100) as u8);
        Ok(Self {
            access_technology: generation(number(modem, "AccessTechnologies")),
            path,
            sim_path,
            sim,
            own_number,
            operator,
            registration,
            signal_percent,
            data_detached: network.is_some_and(|network| {
                number(network, "PacketServiceState") == PACKET_SERVICE_DETACHED
            }),
        })
    }

    /// Refuses unless the SIM can carry data.
    fn sim_ready(&self) -> Result<(), DaemonError> {
        match self.sim {
            SimState::Ready => Ok(()),
            SimState::PinRequired { .. } => Err(failure(
                "sim_pin_required",
                "The SIM is locked. Unlock it with its PIN first.".to_owned(),
            )),
            SimState::PukRequired { .. } => Err(puk_required()),
            SimState::CarrierLocked => Err(failure(
                "sim_carrier_locked",
                "This phone is locked to another carrier or SIM. Ask that carrier to unlock it."
                    .to_owned(),
            )),
            SimState::Missing => Err(sim_missing()),
        }
    }
}

fn number(properties: &Properties, name: &str) -> u32 {
    properties
        .get(name)
        .and_then(|value| value.downcast_ref::<u32>().ok())
        .unwrap_or(0)
}

/// SIM-PIN2 and SIM-PUK2 guard only fixed dialing numbers: such a SIM still works, and modems
/// report them while registered.
fn sim_state(modem: &Properties) -> SimState {
    let retries = modem
        .get("UnlockRetries")
        .and_then(|retries| retries.try_clone().ok())
        .and_then(|retries| HashMap::<u32, u32>::try_from(retries).ok())
        .unwrap_or_default();
    let retries_left = |lock: u32| {
        retries
            .get(&lock)
            .filter(|left| **left != RETRIES_UNKNOWN)
            .and_then(|left| u8::try_from(*left).ok())
    };
    match number(modem, "UnlockRequired") {
        LOCK_SIM_PIN => SimState::PinRequired {
            retries_left: retries_left(LOCK_SIM_PIN),
        },
        LOCK_SIM_PUK => SimState::PukRequired {
            retries_left: retries_left(LOCK_SIM_PUK),
        },
        0 | 1 | LOCK_SIM_PIN2 | LOCK_SIM_PUK2 => SimState::Ready,
        // The PH-* personalization locks.
        _ => SimState::CarrierLocked,
    }
}

/// MMModem3gppRegistrationState.
fn registration(state: u32) -> MobileRegistration {
    match state {
        1 | 6 | 9 => MobileRegistration::Home,
        5 | 7 | 10 => MobileRegistration::Roaming,
        2 => MobileRegistration::Searching,
        3 => MobileRegistration::Denied,
        _ => MobileRegistration::None,
    }
}

fn generation(technologies: u32) -> Option<MobileAccessTechnology> {
    if technologies & TECH_5G != 0 {
        Some(MobileAccessTechnology::G5)
    } else if technologies & TECH_4G != 0 {
        Some(MobileAccessTechnology::G4)
    } else if technologies & TECH_3G != 0 {
        Some(MobileAccessTechnology::G3)
    } else if technologies & TECH_2G != 0 {
        Some(MobileAccessTechnology::G2)
    } else {
        None
    }
}

/// A saved NetworkManager mobile (gsm) connection the modem can use.
struct DataConnection {
    path: OwnedObjectPath,
    settings: SettingsMap,
}

impl DataConnection {
    fn flag(&self, section: &str, key: &str, unset: bool) -> bool {
        self.settings
            .get(section)
            .and_then(|values| values.get(key))
            .and_then(|value| value.downcast_ref::<bool>().ok())
            .unwrap_or(unset)
    }

    fn autoconnect(&self) -> bool {
        self.flag("connection", "autoconnect", true)
    }

    fn roaming_allowed(&self) -> bool {
        !self.flag("gsm", "home-only", false)
    }
}

/// The connection created the first time data is switched on, roaming is set, or a phone with a ready SIM
/// has none: NetworkManager picks the APN for the SIM's carrier from its provider database.
fn new_data_connection(
    autoconnect: bool,
    roaming_allowed: bool,
) -> HashMap<&'static str, HashMap<&'static str, Value<'static>>> {
    HashMap::from([
        (
            "connection",
            HashMap::from([
                ("type", Value::from("gsm")),
                ("id", Value::from("Mobile data")),
                ("uuid", Value::from(uuid::Uuid::new_v4().to_string())),
                ("autoconnect", Value::from(autoconnect)),
            ]),
        ),
        (
            "gsm",
            HashMap::from([
                ("auto-config", Value::from(true)),
                ("home-only", Value::from(!roaming_allowed)),
            ]),
        ),
        (
            "ipv4",
            HashMap::from([
                ("method", Value::from("auto")),
                ("route-metric", Value::from(DATA_ROUTE_METRIC)),
            ]),
        ),
        (
            "ipv6",
            HashMap::from([
                ("method", Value::from("auto")),
                ("route-metric", Value::from(DATA_ROUTE_METRIC)),
            ]),
        ),
    ])
}

/// The modem says each change of its SIM, its lock and its registration; a modem that restarts
/// leaves ModemManager's objects and comes back to them.
pub(super) const WATCHED: Watched = Watched {
    service: super::MODEM,
    objects: Place::Under(MODEM_MANAGER),
    properties: &[
        (
            MODEM,
            &[
                "PrimarySimSlot",
                "Sim",
                "SimSlots",
                "State",
                "StateFailedReason",
                "UnlockRequired",
            ],
        ),
        (MODEM_3GPP, &["RegistrationState"]),
    ],
    levels: &[],
    signals: &[],
    object_manager: Some(MODEM_MANAGER),
};

/// What the mobile panel shows: the SIM and its lock, the carrier, the registration, the
/// generation and the signal from ModemManager, and from NetworkManager the mobile data switch,
/// its connection and the roaming setting of the saved connection. The modem reports its
/// signal quality all the time.
pub(super) const PANEL: &[Watched] = &[
    Watched {
        service: super::MODEM,
        objects: Place::Under(MODEM_MANAGER),
        properties: &[
            (
                MODEM,
                &[
                    "AccessTechnologies",
                    "OwnNumbers",
                    "PrimarySimSlot",
                    "Sim",
                    "SimSlots",
                    "State",
                    "StateFailedReason",
                    "UnlockRequired",
                    "UnlockRetries",
                ],
            ),
            (
                MODEM_3GPP,
                &["OperatorName", "PacketServiceState", "RegistrationState"],
            ),
        ],
        levels: &[(MODEM, "SignalQuality")],
        signals: &[],
        object_manager: Some(MODEM_MANAGER),
    },
    Watched {
        service: super::NETWORK,
        objects: Place::Under("/org/freedesktop/NetworkManager"),
        properties: &[
            (NETWORK_MANAGER, &["WwanEnabled"]),
            (
                "org.freedesktop.NetworkManager.Device",
                &["ActiveConnection", "State"],
            ),
            ("org.freedesktop.NetworkManager.Settings", &["Connections"]),
        ],
        levels: &[],
        signals: &[(
            "org.freedesktop.NetworkManager.Settings.Connection",
            "Updated",
        )],
        object_manager: None,
    },
];

/// The SIM and its network as the device's events see them.
pub(super) struct Sim {
    pub(super) missing: bool,
    pub(super) pin_required: bool,
    pub(super) ready: bool,
    /// Registered on a mobile network, the SIM's own carrier's or another's.
    pub(super) on_network: bool,
}

/// What checking the phone's default mobile data connection found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DefaultData {
    /// Saved the default mobile data connection with data on.
    Created,
    /// A mobile data connection is already saved (on or off) and was left alone.
    AlreadyExists,
    /// The SIM is missing or locked, so no connection is created yet.
    SimNotReady,
    /// NetworkManager has not exposed the modem device yet; retry once it does.
    WaitingForNetworkDevice,
}

/// Whether this machine reaches the internet over mobile data, or over another connection that counts every byte, such as
/// the hotspot of another phone. `None`: NetworkManager does not say.
pub(super) async fn counts_bytes(bus: &Connection) -> Option<bool> {
    let manager =
        OwnedObjectPath::from(ObjectPath::from_static_str_unchecked(NETWORK_MANAGER_PATH));
    let route = super::properties(bus, NETWORK_MANAGER, &manager, NETWORK_MANAGER)
        .await
        .ok()?;
    let kind = route.get("PrimaryConnectionType")?;
    let mobile = matches!(kind.downcast_ref::<&str>().ok()?, "gsm" | "cdma");
    // NetworkManager's own words: 1 is yes, 3 is "probably".
    let counted = route
        .get("Metered")
        .and_then(|metered| metered.downcast_ref::<u32>().ok())
        .is_some_and(|metered| matches!(metered, 1 | 3));
    Some(mobile || counted)
}

/// Whether mobile data is this machine's way to the internet and the network has taken it away, as many networks do
/// from just before a call rings until it ends. A phone that keeps its data during calls stays attached. `false`
/// while either service does not say.
pub(super) async fn data_cut(bus: &Connection) -> bool {
    let manager =
        OwnedObjectPath::from(ObjectPath::from_static_str_unchecked(NETWORK_MANAGER_PATH));
    let mobile = Mobile::new(bus);
    let (route, modem) = tokio::join!(
        super::properties(bus, NETWORK_MANAGER, &manager, NETWORK_MANAGER),
        mobile.modem()
    );
    // Empty: NetworkManager has let the mobile connection go, and no other one is up.
    let over_mobile_data = route
        .ok()
        .and_then(|manager| {
            let kind = manager.get("PrimaryConnectionType")?;
            Some(matches!(kind.downcast_ref::<&str>().ok()?, "gsm" | ""))
        })
        .unwrap_or(false);
    over_mobile_data && modem.is_ok_and(|modem| modem.data_detached)
}

pub(super) struct Mobile<'a> {
    bus: &'a Connection,
}

impl<'a> Mobile<'a> {
    pub(super) fn new(bus: &'a Connection) -> Self {
        Self { bus }
    }

    pub(super) async fn run(&self, command: MobileCommand) -> Result<MobileState, DaemonError> {
        match command {
            MobileCommand::Status => self.status().await,
            MobileCommand::SetDataEnabled { on } => self.set_data_enabled(on).await,
            MobileCommand::SetDataRoaming { allowed } => self.set_data_roaming(allowed).await,
            MobileCommand::UnlockSim { pin } => self.unlock_sim(&pin).await,
            MobileCommand::UnlockSimPuk { puk, new_pin } => {
                self.unlock_sim_puk(&puk, &new_pin).await
            }
        }
    }

    /// The SIM now; `None` on a machine without a modem and while ModemManager does not answer.
    pub(super) async fn sim(&self) -> Option<Sim> {
        let modem = self.modem().await.ok()?;
        Some(Sim {
            missing: matches!(modem.sim, SimState::Missing),
            pin_required: matches!(
                modem.sim,
                SimState::PinRequired { .. } | SimState::PukRequired { .. }
            ),
            ready: matches!(modem.sim, SimState::Ready),
            on_network: matches!(
                modem.registration,
                MobileRegistration::Home | MobileRegistration::Roaming
            ),
        })
    }

    /// Every phone has mobile data on, below Wi-Fi, like any phone (Miguel, row 1309): when the SIM is ready and
    /// the phone has no mobile connection yet, the default one is saved with its switch on and NetworkManager
    /// brings it up. A connection the phone already has, on or off, is the person's and is never touched.
    pub(super) async fn ensure_default_data(&self) -> Result<DefaultData, DaemonError> {
        let modem = self.modem().await?;
        if !matches!(modem.sim, SimState::Ready) {
            return Ok(DefaultData::SimNotReady);
        }
        let manager = self.manager().await?;
        let Some(device) = self.device(&manager, &modem.path).await? else {
            return Ok(DefaultData::WaitingForNetworkDevice);
        };
        if !self.connections(Some(&device)).await?.is_empty() {
            return Ok(DefaultData::AlreadyExists);
        }
        SettingsProxy::new(self.bus)
            .await
            .map_err(network_refused)?
            .add_connection(new_data_connection(true, false))
            .await
            .map_err(network_refused)?;
        Ok(DefaultData::Created)
    }

    async fn status(&self) -> Result<MobileState, DaemonError> {
        let modem = self.modem().await?;
        let manager = self.manager().await?;
        let wwan_enabled = manager.wwan_enabled().await.map_err(network_refused)?;
        let device = self.device(&manager, &modem.path).await?;
        let connections = self.connections(device.as_ref()).await?;
        let data_connected = match &device {
            Some(device) => {
                device.state().await.map_err(network_refused)? == DEVICE_STATE_ACTIVATED
            }
            None => false,
        };
        Ok(MobileState {
            sim: modem.sim,
            own_number: modem.own_number,
            operator: modem.operator,
            registration: modem.registration,
            access_technology: modem.access_technology,
            signal_percent: modem.signal_percent,
            data_enabled: wwan_enabled && connections.iter().any(DataConnection::autoconnect),
            data_connected,
            data_roaming_allowed: !connections.is_empty()
                && connections.iter().all(DataConnection::roaming_allowed),
        })
    }

    /// The switch is the connections' autoconnect, as in the phone shell, so it outlasts restarts.
    /// Off never turns the modem off (`WwanEnabled`): calls and SMS keep working.
    async fn set_data_enabled(&self, on: bool) -> Result<MobileState, DaemonError> {
        let modem = self.modem().await?;
        let manager = self.manager().await?;
        let device = self.device(&manager, &modem.path).await?;
        let connections = self.connections(device.as_ref()).await?;
        if !on {
            for connection in connections.iter().filter(|c| c.autoconnect()) {
                self.update(connection, "connection", "autoconnect", false)
                    .await?;
            }
            if let Some(device) = &device {
                if device
                    .active_connection()
                    .await
                    .map_err(network_refused)?
                    .as_str()
                    != "/"
                {
                    device.disconnect().await.map_err(network_refused)?;
                }
            }
            return self.status().await;
        }
        modem.sim_ready()?;
        let device = device.ok_or_else(|| {
            failure(
                "mobile_data_unavailable",
                "This phone's modem is not ready for mobile data yet. Try again in a moment."
                    .to_owned(),
            )
        })?;
        if !manager.wwan_enabled().await.map_err(network_refused)? {
            manager
                .set_wwan_enabled(true)
                .await
                .map_err(network_refused)?;
        }
        for connection in connections.iter().filter(|c| !c.autoconnect()) {
            self.update(connection, "connection", "autoconnect", true)
                .await?;
        }
        if device
            .active_connection()
            .await
            .map_err(network_refused)?
            .as_str()
            == "/"
        {
            let root = ObjectPath::from_static_str_unchecked("/");
            match connections.first() {
                Some(connection) => {
                    manager
                        .activate_connection(&connection.path, device.inner().path(), &root)
                        .await
                        .map_err(network_refused)?;
                }
                None => {
                    manager
                        .add_and_activate_connection(
                            new_data_connection(true, false),
                            device.inner().path(),
                            &root,
                        )
                        .await
                        .map_err(network_refused)?;
                }
            }
        }
        self.status().await
    }

    /// While roaming with data on, a changed setting starts the connection again so it holds now:
    /// data drops when roaming is forbidden and comes up when roaming is allowed.
    async fn set_data_roaming(&self, allowed: bool) -> Result<MobileState, DaemonError> {
        let modem = self.modem().await?;
        let manager = self.manager().await?;
        let device = self.device(&manager, &modem.path).await?;
        let connections = self.connections(device.as_ref()).await?;
        if connections.is_empty() {
            SettingsProxy::new(self.bus)
                .await
                .map_err(network_refused)?
                .add_connection(new_data_connection(false, allowed))
                .await
                .map_err(network_refused)?;
            return self.status().await;
        }
        let changed: Vec<_> = connections
            .iter()
            .filter(|c| c.roaming_allowed() != allowed)
            .collect();
        for connection in &changed {
            self.update(connection, "gsm", "home-only", !allowed)
                .await?;
        }
        let data_on = manager.wwan_enabled().await.map_err(network_refused)?
            && connections.iter().any(DataConnection::autoconnect);
        if let (MobileRegistration::Roaming, true, false, Some(device)) =
            (modem.registration, data_on, changed.is_empty(), &device)
        {
            let root = ObjectPath::from_static_str_unchecked("/");
            manager
                .activate_connection(&connections[0].path, device.inner().path(), &root)
                .await
                .map_err(network_refused)?;
        }
        self.status().await
    }

    /// Only a well-formed PIN reaches the SIM, so a typo never costs one of its few tries.
    async fn unlock_sim(&self, pin: &SimPin) -> Result<MobileState, DaemonError> {
        let digits = pin.expose_secret();
        validate_pin_digits(digits)?;
        let modem = self.modem().await?;
        match modem.sim {
            SimState::Ready => return self.status().await,
            SimState::PinRequired { .. } => {}
            _ => modem.sim_ready()?,
        }
        let sim_path = modem.sim_path.ok_or_else(sim_missing)?;
        let sim = SimProxy::builder(self.bus)
            .path(sim_path)
            .map_err(modem_refused)?
            .build()
            .await
            .map_err(modem_refused)?;
        match sim.send_pin(digits).await {
            Ok(()) => self.status().await,
            Err(error) => match modem_error(&error).as_deref() {
                Some("MobileEquipment.IncorrectPassword") => match self.modem().await?.sim {
                    SimState::PinRequired { retries_left } => Err(wrong_pin(retries_left)),
                    SimState::PukRequired { .. } => Err(puk_required()),
                    _ => Err(wrong_pin(None)),
                },
                Some("MobileEquipment.SimPuk") => Err(puk_required()),
                _ => Err(modem_refused(error)),
            },
        }
    }

    /// Only a well-formed 8-digit PUK and 4-to-8-digit new PIN reach the SIM, so a typo never
    /// costs one of the PUK's tries.
    async fn unlock_sim_puk(
        &self,
        puk: &SimPuk,
        new_pin: &SimPin,
    ) -> Result<MobileState, DaemonError> {
        let puk_digits = puk.expose_secret();
        if puk_digits.len() != 8 || !puk_digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(failure(
                "sim_puk_invalid",
                "A SIM PUK is 8 digits. Check it and try again; nothing was sent to the SIM."
                    .to_owned(),
            ));
        }
        let pin_digits = new_pin.expose_secret();
        validate_pin_digits(pin_digits)?;
        let modem = self.modem().await?;
        match modem.sim {
            SimState::Ready => return self.status().await,
            SimState::PukRequired {
                retries_left: Some(0),
            } => return Err(puk_blocked()),
            SimState::PukRequired { .. } => {}
            _ => modem.sim_ready()?,
        }
        let sim_path = modem.sim_path.ok_or_else(sim_missing)?;
        let sim = SimProxy::builder(self.bus)
            .path(sim_path)
            .map_err(modem_refused)?
            .build()
            .await
            .map_err(modem_refused)?;
        match sim.send_puk(puk_digits, pin_digits).await {
            Ok(()) => self.status().await,
            Err(error) => match modem_error(&error).as_deref() {
                Some("MobileEquipment.IncorrectPassword" | "MobileEquipment.SimPuk") => {
                    match self.modem().await?.sim {
                        SimState::PukRequired {
                            retries_left: Some(0),
                        } => Err(puk_blocked()),
                        SimState::PukRequired { retries_left } => Err(wrong_puk(retries_left)),
                        _ => Err(wrong_puk(None)),
                    }
                }
                Some("MobileEquipment.SimFailure" | "MobileEquipment.SimWrong") => {
                    Err(puk_blocked())
                }
                Some("MobileEquipment.SimPin") => Err(failure(
                    "sim_pin_required",
                    "The SIM waits for its PIN, not a PUK. Enter the SIM PIN instead.".to_owned(),
                )),
                _ => Err(modem_refused(error)),
            },
        }
    }

    async fn modem(&self) -> Result<Modem, DaemonError> {
        let managed = ModemObjectsProxy::new(self.bus)
            .await
            .map_err(modem_refused)?
            .get_managed_objects()
            .await
            .map_err(modem_refused)?;
        Modem::read(managed)
    }

    async fn manager(&self) -> Result<NetworkManagerProxy<'a>, DaemonError> {
        NetworkManagerProxy::new(self.bus)
            .await
            .map_err(network_refused)
    }

    /// NetworkManager's device for the modem; none while NetworkManager has not taken it up.
    async fn device(
        &self,
        manager: &NetworkManagerProxy<'a>,
        modem: &ObjectPath<'_>,
    ) -> Result<Option<DeviceProxy<'a>>, DaemonError> {
        for path in manager.get_devices().await.map_err(network_refused)? {
            let device = DeviceProxy::builder(self.bus)
                .path(path)
                .map_err(network_refused)?
                .build()
                .await
                .map_err(network_refused)?;
            if device.device_type().await.map_err(network_refused)? == DEVICE_TYPE_MODEM
                && device.udi().await.map_err(network_refused)? == modem.as_str()
            {
                return Ok(Some(device));
            }
        }
        Ok(None)
    }

    /// Saved gsm connections not bound to another interface than the modem's.
    async fn connections(
        &self,
        device: Option<&DeviceProxy<'a>>,
    ) -> Result<Vec<DataConnection>, DaemonError> {
        let interface = match device {
            Some(device) => Some(device.interface().await.map_err(network_refused)?),
            None => None,
        };
        let settings = SettingsProxy::new(self.bus)
            .await
            .map_err(network_refused)?;
        let mut found = Vec::new();
        for path in settings.list_connections().await.map_err(network_refused)? {
            let values = self
                .saved_connection(path.clone())
                .await?
                .get_settings()
                .await
                .map_err(network_refused)?;
            let text = |key: &str| {
                values
                    .get("connection")
                    .and_then(|connection| connection.get(key))
                    .and_then(|value| value.downcast_ref::<&str>().ok())
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            };
            let bound_elsewhere = text("interface-name")
                .is_some_and(|bound| interface.as_deref() != Some(bound.as_str()));
            if text("type").as_deref() == Some("gsm") && !bound_elsewhere {
                found.push(DataConnection {
                    path,
                    settings: values,
                });
            }
        }
        Ok(found)
    }

    async fn update(
        &self,
        connection: &DataConnection,
        section: &str,
        key: &str,
        value: bool,
    ) -> Result<(), DaemonError> {
        let mut settings = connection.settings.clone();
        settings
            .entry(section.to_owned())
            .or_default()
            .insert(key.to_owned(), OwnedValue::from(value));
        self.saved_connection(connection.path.clone())
            .await?
            .update(&settings)
            .await
            .map_err(network_refused)
    }

    async fn saved_connection(
        &self,
        path: OwnedObjectPath,
    ) -> Result<SavedConnectionProxy<'a>, DaemonError> {
        SavedConnectionProxy::builder(self.bus)
            .path(path)
            .map_err(network_refused)?
            .build()
            .await
            .map_err(network_refused)
    }
}

fn modem_rank<'a>(path: &'a OwnedObjectPath, modem: &Properties) -> (u8, Option<u64>, &'a str) {
    let has_sim = modem
        .get("Sim")
        .and_then(|sim| sim.downcast_ref::<ObjectPath<'_>>().ok())
        .is_some_and(|sim| sim.as_str() != "/")
        && number(modem, "StateFailedReason") != FAILED_SIM_MISSING;
    let index = path
        .as_str()
        .rsplit('/')
        .next()
        .and_then(|segment| segment.parse::<u64>().ok());
    (if has_sim { 0 } else { 1 }, index, path.as_str())
}

fn validate_pin_digits(digits: &str) -> Result<(), DaemonError> {
    if !(4..=8).contains(&digits.len()) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(failure(
            "sim_pin_invalid",
            "A SIM PIN is 4 to 8 digits. Check it and try again; nothing was sent to the SIM."
                .to_owned(),
        ));
    }
    Ok(())
}

fn failure(code: &str, message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message,
    }
}

fn wrong_pin(retries_left: Option<u8>) -> DaemonError {
    let message = match retries_left {
        Some(1) => "That SIM PIN is wrong. 1 try is left before the SIM is blocked and needs its PUK from your carrier.".to_owned(),
        Some(left) => format!("That SIM PIN is wrong. {left} tries are left before the SIM is blocked and needs its PUK from your carrier."),
        None => "That SIM PIN is wrong. Check it before trying again: a few wrong tries block the SIM until its PUK from your carrier is entered.".to_owned(),
    };
    failure("sim_pin_wrong", message)
}

fn wrong_puk(retries_left: Option<u8>) -> DaemonError {
    let message = match retries_left {
        Some(1) => "That SIM PUK is wrong. 1 try is left before the SIM is permanently blocked.".to_owned(),
        Some(left) => format!("That SIM PUK is wrong. {left} tries are left before the SIM is permanently blocked."),
        None => "That SIM PUK is wrong. Check it before trying again: too many wrong tries permanently block the SIM.".to_owned(),
    };
    failure("sim_puk_wrong", message)
}

fn puk_blocked() -> DaemonError {
    failure(
        "sim_puk_blocked",
        "No SIM PUK tries are left. The SIM is permanently blocked; ask your carrier for a replacement SIM.".to_owned(),
    )
}

fn sim_missing() -> DaemonError {
    failure(
        "sim_missing",
        "No SIM card is in the phone. Insert one and try again.".to_owned(),
    )
}

fn puk_required() -> DaemonError {
    failure(
        "sim_puk_required",
        "The SIM is blocked after too many wrong PINs and needs its PUK. Get the PUK from your carrier (it is often on the card the SIM came on) and enter it with a new PIN to unlock the SIM.".to_owned(),
    )
}

/// The name of a ModemManager refusal without its `org.freedesktop.ModemManager1.Error.` prefix.
fn modem_error(error: &zbus::Error) -> Option<String> {
    Some(
        refusal_name(error)?
            .strip_prefix(MODEM_MANAGER_ERROR)?
            .to_owned(),
    )
}

/// A service's refusal in plain words; what the service itself said goes to the log.
fn service_refused(error: zbus::Error, service: Spoken, own_errors: &str) -> DaemonError {
    if timed_out(&error) {
        return failure("mobile_unavailable", service.timed_out());
    }
    match refusal_name(&error).as_deref() {
        Some(name)
            if name == "org.freedesktop.DBus.Error.AccessDenied"
                || name == "org.freedesktop.ModemManager1.Error.Core.Unauthorized"
                || (name.starts_with(NETWORK_MANAGER) && name.ends_with(".PermissionDenied")) =>
        {
            service.not_allowed("change mobile data or the SIM")
        }
        Some(name) if name.starts_with(own_errors) => {
            log_warn(
                "the service refused a mobile request",
                serde_json::json!({"service": service.program(), "error": error.to_string()}),
            );
            failure("mobile_refused", service.refused())
        }
        _ => {
            log_warn(
                "the service does not answer a mobile request",
                serde_json::json!({"service": service.program(), "error": error.to_string()}),
            );
            failure("mobile_unavailable", service.unanswered())
        }
    }
}

/// ModemManager runs and leaves a question open.
pub(super) fn modem_silence() -> DaemonError {
    failure("mobile_unavailable", MODEM_SILENCE.to_owned())
}

pub(super) fn modem_was_silent(error: &DaemonError) -> bool {
    matches!(error, DaemonError::MachineRequest { message, .. } if message == MODEM_SILENCE)
}

fn modem_refused(error: zbus::Error) -> DaemonError {
    if timed_out(&error)
        || refusal_name(&error).as_deref() == Some("org.freedesktop.DBus.Error.NoReply")
    {
        return modem_silence();
    }
    service_refused(error, refusals::MODEM, MODEM_MANAGER_ERROR)
}

fn network_refused(error: zbus::Error) -> DaemonError {
    service_refused(error, refusals::MOBILE_DATA, NETWORK_MANAGER)
}
