//! Phone and machine device services: the Linux services a phone's system controls run on.
use super::*;
use std::fmt;
use zeroize::Zeroize as _;

/// One system-control area. Each is backed by the standard Linux service named in
/// [`DeviceAvailability::Available`], the same one the desktop shell uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceArea {
    /// Wi-Fi and wired networks (NetworkManager).
    Network,
    /// Bluetooth (BlueZ).
    Bluetooth,
    /// Mobile data, SIM, SMS and calls (ModemManager).
    Modem,
    /// Volume, mute and audio devices (PipeWire).
    Sound,
    /// Screen brightness (the kernel backlight, set through logind).
    Display,
    /// Battery and charging (UPower).
    Power,
    /// The address book shared with the phone's own apps (evolution-data-server).
    Contacts,
}

impl DeviceArea {
    pub const ALL: [DeviceArea; 7] = [
        DeviceArea::Network,
        DeviceArea::Bluetooth,
        DeviceArea::Modem,
        DeviceArea::Sound,
        DeviceArea::Display,
        DeviceArea::Power,
        DeviceArea::Contacts,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceCommand {
    /// Which areas this machine has; never changes any setting.
    Areas,
    /// Wi-Fi through NetworkManager.
    Wifi(WifiCommand),
    /// Bluetooth through BlueZ.
    Bluetooth(BluetoothCommand),
    /// Mobile data and the SIM through ModemManager and NetworkManager.
    Mobile(MobileCommand),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WifiCommand {
    /// The Wi-Fi radio and the networks in range.
    Status,
    /// Turns the Wi-Fi radio on or off.
    SetEnabled { enabled: bool },
    /// Asks the radio to look for networks; new ones appear in a later status within seconds.
    Scan,
    /// Joins a network: a saved one with its saved settings, a new secured one with `password`.
    Connect {
        ssid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<WifiPassword>,
    },
    /// Forgets a saved network, so the phone no longer joins it by itself.
    Forget { ssid: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BluetoothCommand {
    /// The Bluetooth switch, whether it scans, and the devices it knows or sees.
    Status,
    /// Turns Bluetooth on or off.
    SetEnabled { enabled: bool },
    /// Starts or stops looking for devices; the phone shell scans while its Bluetooth panel is
    /// open, and devices found appear in a later status within seconds.
    SetDiscovering { on: bool },
    /// Pairs with a device and trusts it, so it connects again by itself.
    Pair { address: String },
    /// Connects a known device.
    Connect { address: String },
    /// Disconnects a connected device; it stays paired.
    Disconnect { address: String },
    /// Forgets a device: unpairs it and removes it from the known devices.
    Forget { address: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MobileCommand {
    /// The modem, its SIM, the network it is on and the mobile data switch.
    Status,
    /// Turns mobile data on or off; on keeps it on across restarts, like the phone shell's switch.
    SetDataEnabled { on: bool },
    /// Allows or forbids mobile data while roaming on another carrier's network.
    SetDataRoaming { allowed: bool },
    /// Unlocks a PIN-locked SIM with its PIN.
    UnlockSim { pin: SimPin },
}

/// A Wi-Fi password the person typed. Redacted in `Debug`, request logs and replays; zeroed on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WifiPassword(String);

impl WifiPassword {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for WifiPassword {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WifiPassword([REDACTED])")
    }
}

impl Drop for WifiPassword {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A SIM PIN the person typed. Redacted in `Debug`, request logs and replays; zeroed on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SimPin(String);

impl SimPin {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SimPin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SimPin([REDACTED])")
    }
}

impl Drop for SimPin {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceRequest {
    pub command: DeviceCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceAvailability {
    /// The area's service runs here; `service` names it for the person.
    Available { service: String },
    /// This machine has no such service; `reason` says what is missing.
    Absent { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceAreaStatus {
    pub area: DeviceArea,
    pub availability: DeviceAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceResult {
    /// Every area in [`DeviceArea::ALL`] order.
    Areas { areas: Vec<DeviceAreaStatus> },
    /// The Wi-Fi state after the command.
    Wifi { wifi: WifiState },
    /// The Bluetooth state after the command.
    Bluetooth { bluetooth: BluetoothState },
    /// The mobile state after the command.
    Mobile { mobile: MobileState },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiState {
    /// The person's Wi-Fi switch.
    pub enabled: bool,
    /// False while a hardware switch or airplane mode keeps the radio off.
    pub radio_available: bool,
    /// The joined network first, then by signal strength; one entry per network name.
    pub networks: Vec<WifiNetwork>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiNetwork {
    pub ssid: String,
    /// Signal strength in percent.
    pub strength: u8,
    pub security: WifiSecurity,
    pub connected: bool,
    /// The phone has settings for it and joins it by itself.
    pub saved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSecurity {
    Open,
    /// WPA/WPA2/WPA3 personal: one password.
    Password,
    /// 802.1X: a user name and certificate; joined from the phone's own settings for now.
    Enterprise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BluetoothState {
    /// The person's Bluetooth switch.
    pub enabled: bool,
    /// The adapter is looking for devices, for this kernel or another client such as the shell.
    pub discovering: bool,
    /// Connected devices first, then paired ones, then by name; never reordered by signal.
    pub devices: Vec<BluetoothDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BluetoothDevice {
    /// The device's address (`AA:BB:CC:DD:EE:FF`); commands name a device by it.
    pub address: String,
    /// The name the person sees: the device's alias, or its address when it has none.
    pub name: String,
    pub kind: BluetoothDeviceKind,
    pub paired: bool,
    pub connected: bool,
    /// Battery charge in percent, for devices that report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_percent: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BluetoothDeviceKind {
    /// Headsets, headphones and speakers.
    Audio,
    Keyboard,
    /// Mice and tablets.
    Pointer,
    Phone,
    Computer,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileState {
    pub sim: SimState,
    /// The carrier the phone is registered with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    pub registration: MobileRegistration,
    /// The best radio generation in use, while registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_technology: Option<MobileAccessTechnology>,
    /// Signal strength in percent.
    pub signal_percent: u8,
    /// The person's mobile data switch.
    pub data_enabled: bool,
    /// Mobile data is up now.
    pub data_connected: bool,
    /// Mobile data may run while roaming on another carrier's network.
    pub data_roaming_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SimState {
    /// No SIM card is in the phone.
    Missing,
    /// The SIM waits for its PIN; `retries_left` wrong PINs block it until its PUK is entered.
    PinRequired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retries_left: Option<u8>,
    },
    /// Too many wrong PINs blocked the SIM; only the carrier's PUK unblocks it.
    PukRequired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retries_left: Option<u8>,
    },
    /// The phone is locked to another carrier or SIM; only that carrier unlocks it.
    CarrierLocked,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileRegistration {
    /// On the SIM's own carrier.
    Home,
    /// On another carrier's network.
    Roaming,
    Searching,
    /// The network refused the SIM.
    Denied,
    /// Not on any network.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MobileAccessTechnology {
    #[serde(rename = "2g")]
    G2,
    #[serde(rename = "3g")]
    G3,
    #[serde(rename = "4g")]
    G4,
    #[serde(rename = "5g")]
    G5,
}
