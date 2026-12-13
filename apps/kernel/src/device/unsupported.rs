//! Device services off Linux. A phone's system controls run on Linux services (NetworkManager,
//! BlueZ, ModemManager and the others), so on another system every area is absent and says so.
use crate::error::DaemonError;
use crate::local::{DeviceArea, DeviceAreaStatus, DeviceAvailability, DeviceCommand, DeviceResult};

const NEEDS_LINUX: &str = "Device services need Linux.";

/// Nothing to find on this system.
#[derive(Debug, Clone)]
pub struct DeviceEnvironment;

impl DeviceEnvironment {
    pub fn of_this_machine(_settings_dir: std::path::PathBuf) -> Self {
        Self
    }

    #[cfg(test)]
    pub fn without_buses(_dir: &std::path::Path) -> Self {
        Self
    }
}

#[path = "panel.rs"]
mod panel;
pub(crate) use panel::{Followed, PanelWatch};

pub struct DeviceServices {
    panels: panel::Panels,
}

impl DeviceServices {
    pub(crate) async fn quiet_periods_ms(&self, _oldest_card_ms: u64) -> Vec<std::ops::Range<u64>> {
        Vec::new()
    }
    pub fn new(_environment: DeviceEnvironment) -> Self {
        Self {
            panels: panel::Panels::new(),
        }
    }

    /// Nothing is followed off Linux, where no area has a service: the watch hears only of
    /// the requests made through the kernel, which are all refused.
    pub(crate) fn follow(&self, followed: Followed) -> PanelWatch {
        self.panels.follow(followed, |_tell| async {})
    }

    pub(crate) fn contacts_mark(&self) -> String {
        self.panels.mark(Followed::Area(DeviceArea::Contacts))
    }

    pub async fn handle(&self, command: DeviceCommand) -> Result<DeviceResult, DaemonError> {
        if let Some(area) = command.area().filter(|_| !command.is_read()) {
            self.panels.tell(Followed::Area(area));
        }
        match command {
            DeviceCommand::Areas => Ok(DeviceResult::Areas {
                areas: DeviceArea::ALL
                    .into_iter()
                    .map(|area| DeviceAreaStatus {
                        area,
                        availability: DeviceAvailability::Absent {
                            reason: NEEDS_LINUX.to_owned(),
                        },
                    })
                    .collect(),
            }),
            DeviceCommand::Airplane(_)
            | DeviceCommand::Notifications(_)
            | DeviceCommand::Wifi(_)
            | DeviceCommand::Bluetooth(_)
            | DeviceCommand::Mobile(_)
            | DeviceCommand::Sound(_)
            | DeviceCommand::Display(_)
            | DeviceCommand::Power(_)
            | DeviceCommand::Contacts(_) => Err(DaemonError::MachineRequest {
                code: "device_unsupported".to_owned(),
                message: NEEDS_LINUX.to_owned(),
            }),
        }
    }
}

#[path = "event_kinds.rs"]
mod event_kinds;
pub(crate) use event_kinds::{DeviceCondition, DeviceEvent, DeviceSignal};

impl DeviceServices {
    /// The services that report device events run on Linux: off it there is nothing to follow.
    pub(crate) async fn watch_events(&self, _signals: tokio::sync::mpsc::Sender<DeviceSignal>) {}
}

/// A shell's notification service is reached over D-Bus, which only Linux device services use:
/// off Linux there is never one, so no value of this type exists.
pub(crate) enum Shell {}

impl DeviceServices {
    pub(crate) async fn shell(&self) -> Option<Shell> {
        None
    }
}

impl Shell {
    pub(crate) fn present(&self) -> bool {
        match *self {}
    }

    pub(crate) async fn presence_changed(&mut self) -> Option<bool> {
        match *self {}
    }

    pub(crate) async fn show(
        &mut self,
        _replaces: Option<u32>,
        _summary: &str,
        _body: &str,
    ) -> Option<u32> {
        match *self {}
    }

    pub(crate) async fn close(&self, _id: u32) {
        match *self {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::WifiCommand;

    #[tokio::test]
    async fn every_area_is_absent_and_every_command_says_device_services_need_linux() {
        let services =
            DeviceServices::new(DeviceEnvironment::of_this_machine(std::path::PathBuf::new()));

        let areas = services.handle(DeviceCommand::Areas).await.unwrap();
        let refusal = services
            .handle(DeviceCommand::Wifi(WifiCommand::Status))
            .await
            .unwrap_err();

        let DeviceResult::Areas { areas } = areas else {
            panic!("expected the areas");
        };
        assert_eq!(areas.len(), DeviceArea::ALL.len());
        for status in areas {
            assert_eq!(
                status.availability,
                DeviceAvailability::Absent {
                    reason: "Device services need Linux.".to_owned()
                }
            );
        }
        assert!(matches!(
            refusal,
            DaemonError::MachineRequest { code, message }
                if code == "device_unsupported" && message == "Device services need Linux."
        ));
    }
}
