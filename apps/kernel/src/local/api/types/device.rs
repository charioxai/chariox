//! Phone and machine device services: the Linux services a phone's system controls run on.
use super::*;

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
}
