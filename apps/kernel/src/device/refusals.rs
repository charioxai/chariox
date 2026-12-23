// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What a person reads when a service of this machine refuses a request or does not answer it.
//! The program behind the service helps nobody there, so its name goes to the log.
use super::log_warn;
use crate::error::DaemonError;

/// A service as a person knows it, and the program that is it.
#[derive(Clone, Copy)]
pub(super) struct Spoken {
    name: &'static str,
    program: &'static str,
}

pub(super) const WIFI: Spoken = Spoken::new("Wi-Fi service", "NetworkManager");
pub(super) const BLUETOOTH: Spoken = Spoken::new("Bluetooth service", "BlueZ");
pub(super) const MODEM: Spoken = Spoken::new("mobile network service", "ModemManager");
pub(super) const MOBILE_DATA: Spoken = Spoken::new("mobile network service", "NetworkManager");
pub(super) const SOUND: Spoken = Spoken::new("sound service", "PipeWire");
pub(super) const SCREEN: Spoken = Spoken::new("screen service", "logind");
pub(super) const BATTERY: Spoken = Spoken::new("battery service", "UPower");
pub(super) const CONTACTS: Spoken = Spoken::new("contacts service", "evolution-data-server");

impl Spoken {
    const fn new(name: &'static str, program: &'static str) -> Self {
        Self { name, program }
    }

    pub(super) const fn program(self) -> &'static str {
        self.program
    }

    /// The caller logs what the program said.
    pub(super) fn refused(self) -> String {
        format!("The {} of this machine refused it. Try again.", self.name)
    }

    /// The caller logs why no answer came.
    pub(super) fn unanswered(self) -> String {
        format!(
            "The {} of this machine does not answer. Try again, and restart the machine if it stays this way.",
            self.name
        )
    }

    pub(super) fn timed_out(self) -> String {
        log_warn(
            "the service did not answer in time",
            serde_json::json!({"service": self.program}),
        );
        format!(
            "The {} of this machine did not answer in time. Try again.",
            self.name
        )
    }

    /// The machine keeps Chariox from making this change, such as "change Wi-Fi".
    pub(super) fn not_allowed(self, change: &str) -> DaemonError {
        log_warn(
            "the service does not give Chariox the right to change it",
            serde_json::json!({"service": self.program}),
        );
        DaemonError::MachineRequest {
            code: "device_permission_denied".to_owned(),
            message: format!(
                "This machine does not let Chariox {change}. Use the machine's own settings, or ask whoever set it up to allow this for Chariox."
            ),
        }
    }
}
