//! Device services off Linux. A phone's system controls run on Linux services (NetworkManager,
//! BlueZ, ModemManager and the others), so on another system every area is absent and says so.
use crate::error::DaemonError;
use crate::local::{DeviceArea, DeviceAreaStatus, DeviceAvailability, DeviceCommand, DeviceResult};

const NEEDS_LINUX: &str = "Device services need Linux.";

/// Nothing to find on this system.
#[derive(Debug, Clone)]
pub struct DeviceEnvironment {
    pub lock_state_path: std::path::PathBuf,
}

impl DeviceEnvironment {
    pub fn of_this_machine(_settings_dir: std::path::PathBuf) -> Self {
        Self {
            lock_state_path: crate::config::default_state_dir().join("device-lock.json"),
        }
    }

    #[cfg(test)]
    pub fn without_buses(dir: &std::path::Path) -> Self {
        Self {
            lock_state_path: dir.join("device-lock.json"),
        }
    }
}

#[path = "connectivity_guard.rs"]
pub(crate) mod connectivity_guard;
#[path = "lock.rs"]
pub(crate) mod lock;
#[path = "pairing.rs"]
mod pairing;
#[path = "panel.rs"]
mod panel;
#[path = "phone_number.rs"]
mod phone_number;
#[path = "spoken_turns.rs"]
mod spoken_turns;
pub(crate) use pairing::{
    PairingAnswer, PairingAsk, PairingAsker, PairingQuestion, PAIRING_ANSWER_WAIT,
};
pub(crate) use panel::{Followed, PanelWatch};

/// This machine is not asked how warm it is.
pub(crate) fn hottest_celsius() -> Option<f64> {
    None
}

pub(crate) fn same_phone_number(one: &str, other: &str) -> bool {
    phone_number::same_number(one, other)
}

/// No ModemManager here: nobody ever meets its silence.
pub(crate) fn modem_silence() -> DaemonError {
    DaemonError::MachineRequest {
        code: "device_unsupported".to_owned(),
        message: NEEDS_LINUX.to_owned(),
    }
}

pub(crate) fn modem_was_silent(_error: &DaemonError) -> bool {
    false
}

pub struct DeviceServices {
    connectivity_guard: connectivity_guard::ConnectivityGuard,
    lock: lock::LockController,
    panels: panel::Panels,
    #[cfg(test)]
    battery_question: tokio::sync::watch::Sender<Option<BatteryQuestion>>,
}

impl DeviceServices {
    pub(crate) async fn quiet_periods_ms(&self, _oldest_card_ms: u64) -> Vec<std::ops::Range<u64>> {
        Vec::new()
    }
    pub(crate) async fn do_not_disturb(&self) -> bool {
        false
    }
    pub(crate) async fn shell_notification_ids<T>(&self) -> Option<Result<T, String>> {
        None
    }
    pub(crate) async fn save_shell_notification_ids(&self, _ids: &impl serde::Serialize) {}
    pub fn new(environment: DeviceEnvironment) -> Self {
        Self {
            connectivity_guard: connectivity_guard::ConnectivityGuard::new(),
            lock: lock::LockController::new(environment.lock_state_path),
            panels: panel::Panels::new(),
            #[cfg(test)]
            battery_question: tokio::sync::watch::Sender::new(None),
        }
    }

    pub(crate) async fn over_mobile_data(&self) -> Option<bool> {
        None
    }

    pub(crate) fn has_own_screen(&self) -> bool {
        false
    }

    pub(crate) fn is_pin_configured(&self) -> bool {
        self.lock.is_pin_configured()
    }

    pub(crate) async fn confirm_pin(
        &self,
        pin: crate::local::DevicePin,
    ) -> Result<(), DaemonError> {
        self.lock.confirm_pin(pin).await
    }

    pub(crate) async fn mobile_data_cut(&self) -> bool {
        false
    }

    pub(crate) fn connectivity_revert_wait(&self) -> std::time::Duration {
        connectivity_guard::DEFAULT_CONNECTIVITY_REVERT_WAIT
    }

    pub(crate) fn connectivity_guard(&self) -> &connectivity_guard::ConnectivityGuard {
        &self.connectivity_guard
    }

    pub(crate) async fn save_pending_connectivity_revert(
        &self,
        _pending: Option<&connectivity_guard::PendingConnectivityRevert>,
    ) -> Result<(), DaemonError> {
        Ok(())
    }

    pub(crate) async fn sync_pending_connectivity_revert(&self) -> Result<(), DaemonError> {
        Ok(())
    }

    pub(crate) async fn drive_connectivity_recovery(
        self: std::sync::Arc<Self>,
        _generation: u64,
        _initial: connectivity_guard::PendingConnectivityRevert,
        _cancel_rx: tokio::sync::oneshot::Receiver<()>,
    ) {
    }

    /// Only the device-event task runs it, which runs off Linux only in tests.
    #[cfg(test)]
    pub(crate) async fn recover_pending_connectivity_revert(self: std::sync::Arc<Self>) {}

    pub(crate) async fn revert_steps(
        &self,
        _snapshot: connectivity_guard::PendingConnectivityRevert,
    ) -> Result<(), (connectivity_guard::PendingConnectivityRevert, DaemonError)> {
        Ok(())
    }

    pub(crate) fn spoken_turns(&self) -> &spoken_turns::SpokenTurns {
        self.lock.spoken_turns()
    }

    pub(crate) fn mark_voice_unlocked_turn(&self, prompt_id: &str) {
        self.lock.mark_voice_unlocked_turn(prompt_id);
    }

    pub(crate) fn is_voice_unlocked_turn(&self, prompt_id: &str) -> bool {
        self.lock.is_voice_unlocked_turn(prompt_id)
    }

    pub(crate) fn hey_phone_while_locked(&self) -> bool {
        self.lock.hey_phone_while_locked()
    }

    pub(crate) fn set_hey_phone_status(&self, status: Option<String>) {
        if self.lock.set_hey_phone_status(status) {
            self.panels.tell(Followed::Area(DeviceArea::Lock));
        }
    }

    pub(crate) fn is_locked(&self) -> bool {
        self.lock.is_locked()
    }

    pub(crate) fn locked_message(&self) -> &'static str {
        self.lock.locked_message()
    }

    pub(crate) fn locked_since_ms(&self) -> Option<u64> {
        self.lock.locked_since_ms()
    }

    pub(crate) fn lock_snapshot(&self) -> crate::local::LockState {
        self.lock.snapshot()
    }

    pub(crate) fn subscribe_lock_changes(&self) -> tokio::sync::watch::Receiver<bool> {
        self.lock.subscribe_lock_changes()
    }

    pub(crate) fn subscribe_pin_wait_cancelled(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lock.subscribe_pin_wait_cancelled()
    }

    pub(crate) fn cancel_pin_wait(&self) {
        self.lock.cancel_pin_wait();
    }

    #[cfg(test)]
    pub(crate) fn set_shell_lock_for_test(&self, locked: bool) {
        self.lock.set_shell_observation(Some(locked), None);
    }

    pub(crate) fn record_device_screen_thumbprint(&self, thumbprint: &str) {
        self.lock.record_screen_thumbprint(thumbprint);
    }

    pub(crate) fn is_device_screen_thumbprint(&self, thumbprint: &str) -> bool {
        self.lock.is_screen_thumbprint(thumbprint)
    }

    pub(crate) async fn default_input_muted(&self) -> Option<bool> {
        None
    }

    #[cfg(test)]
    pub(crate) fn note_battery_low(&self, _low: bool) {}

    /// There is no lock screen to talk to, and no reading of the battery or the heat.
    #[cfg(test)]
    pub(crate) fn speech_rest(&self, on_call: bool) -> crate::speech_rest::Rest {
        crate::speech_rest::Machine {
            talks_while_locked: false,
            in_use: on_call,
            memory_short: crate::speech_rest::memory_is_short(),
            battery_low: false,
            hottest_celsius: None,
        }
        .rest()
    }

    pub(crate) fn talk(&self) -> Option<crate::local::LockTalk> {
        None
    }

    pub(crate) fn show_talk(&self, _talk: Option<crate::local::LockTalk>) {}

    /// Only the device-event task runs it, which runs off Linux only in tests.
    #[cfg(test)]
    pub(crate) async fn watch_lock_state(&self) {}

    #[cfg(test)]
    pub(crate) fn set_call_active(&self, _active: bool) {}

    #[cfg(test)]
    pub(crate) async fn watch_quiet_playback(&self) {}

    /// Nothing is followed off Linux, where no area has a service: the watch hears only of
    /// the requests made through the kernel, which are all refused.
    pub(crate) fn follow(&self, followed: Followed) -> PanelWatch {
        self.panels.follow(followed, |_tell| async {})
    }

    pub(crate) fn address_book_comes_with_a_session(&self) -> bool {
        false
    }

    pub(crate) async fn address_book_cards(
        &self,
    ) -> Result<Vec<crate::person_contacts::CardNow>, DaemonError> {
        Err(no_address_book())
    }

    pub(crate) async fn address_book_steps(
        &self,
        steps: Vec<crate::person_contacts::BookStep>,
        _agreed: impl FnMut(crate::durable_state::person_contacts::ContactChange) -> Result<(), DaemonError>
            + Send,
    ) -> Result<usize, DaemonError> {
        if steps.is_empty() {
            Ok(0)
        } else {
            Err(no_address_book())
        }
    }

    pub(crate) async fn handle_asking<F>(
        &self,
        command: DeviceCommand,
        _password: impl FnOnce(String, Option<String>) -> F,
        _pairing: Option<PairingAsker>,
    ) -> Result<DeviceResult, DaemonError>
    where
        F: std::future::Future<Output = Result<Option<zeroize::Zeroizing<String>>, DaemonError>>,
    {
        self.handle(command).await
    }

    pub(crate) async fn location_for(
        &self,
        command: crate::local::LocationCommand,
        _agent: Option<String>,
    ) -> Result<DeviceResult, DaemonError> {
        self.handle(DeviceCommand::Location(command)).await
    }

    pub(crate) fn stop_camera_preview(&self) {}

    pub(crate) fn warm_camera_discovery(&self) {}

    pub(crate) async fn handle_camera_for_actor(
        &self,
        _command: crate::local::CameraCommand,
        _actor: &str,
    ) -> Result<crate::local::CameraResult, DaemonError> {
        Err(DaemonError::MachineRequest {
            code: "device_unsupported".to_owned(),
            message: NEEDS_LINUX.to_owned(),
        })
    }

    pub(crate) async fn preview_camera_frame_only(
        &self,
    ) -> Result<crate::local::CameraPreviewFrame, DaemonError> {
        Err(DaemonError::MachineRequest {
            code: "device_unsupported".to_owned(),
            message: NEEDS_LINUX.to_owned(),
        })
    }

    pub(crate) async fn read_camera_media_preview(
        &self,
        _path: &str,
        _max_dimension: Option<u32>,
    ) -> Result<crate::local::CameraResult, DaemonError> {
        Err(DaemonError::MachineRequest {
            code: "device_unsupported".to_owned(),
            message: NEEDS_LINUX.to_owned(),
        })
    }

    pub(crate) async fn wait_camera_change(
        &self,
        since_revision: u64,
        _timeout: std::time::Duration,
    ) -> (bool, u64) {
        (false, since_revision)
    }
    pub async fn handle(&self, command: DeviceCommand) -> Result<DeviceResult, DaemonError> {
        if let Some(area) = command.area().filter(|_| !command.is_read()) {
            self.panels.tell(Followed::Area(area));
            if area == DeviceArea::Notifications {
                self.panels.tell(Followed::Area(DeviceArea::Lock));
            }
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
            | DeviceCommand::Location(_)
            | DeviceCommand::SignIns(_)
            | DeviceCommand::Camera(_) => Err(DaemonError::MachineRequest {
                code: "device_unsupported".to_owned(),
                message: NEEDS_LINUX.to_owned(),
            }),
            DeviceCommand::Lock(command) => {
                let lock = self
                    .lock
                    .run_command(command, None, std::future::ready(false))
                    .await?;
                Ok(DeviceResult::Lock { lock })
            }
        }
    }
}

// `DeviceCondition` is shared with `web_older` on every system; the remaining device-event
// types are built off Linux only for the tests of the shared device-event handling.
#[path = "event_kinds.rs"]
mod event_kinds;
pub(crate) use event_kinds::DeviceCondition;
#[cfg(test)]
pub(crate) use event_kinds::{BatteryQuestion, DeviceEvent, DeviceSignal};

#[cfg(test)]
impl DeviceServices {
    pub(crate) fn battery_question(&self) -> tokio::sync::watch::Receiver<Option<BatteryQuestion>> {
        self.battery_question.subscribe()
    }

    pub(crate) fn ask_battery_saving(&self, percent: Option<u8>) {
        self.battery_question.send_replace(Some(percent.into()));
    }

    pub(crate) async fn watch_events(&self, _signals: tokio::sync::mpsc::Sender<DeviceSignal>) {}

    pub(crate) async fn watch_telephony_health(
        &self,
        _signals: tokio::sync::mpsc::Sender<DeviceSignal>,
    ) {
    }
}

/// Freedesktop notification urgency level (mirror of `device::shell` on non-Linux targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellAlertUrgency {
    Normal,
    Critical,
}

/// Delivery metadata for a banner-worthy card (mirror of `device::shell` on non-Linux targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShellAlert {
    pub(crate) urgency: ShellAlertUrgency,
    pub(crate) category: &'static str,
    pub(crate) feedback_event: &'static str,
}

impl ShellAlert {
    pub(crate) const fn notice() -> Self {
        Self {
            urgency: ShellAlertUrgency::Normal,
            category: "x-chariox.notice",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn needs_you() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "x-chariox.needs-you",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn message() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "im.received",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn incoming_call() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "x-chariox.call",
            feedback_event: "phone-incoming-call",
        }
    }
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
        _alert: ShellAlert,
    ) -> Option<u32> {
        match *self {}
    }

    pub(crate) async fn alert_locked_device(&self, _alert: ShellAlert) {
        match *self {}
    }

    pub(crate) async fn close(&self, _id: u32) {
        match *self {}
    }

    pub(crate) async fn service_instance(&self) -> Option<String> {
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
            .handle(DeviceCommand::Wifi(WifiCommand::Status {}))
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

fn no_address_book() -> DaemonError {
    DaemonError::MachineRequest {
        code: "contacts_absent".into(),
        message: "This machine has no address book of a phone's. Contacts work here without one."
            .into(),
    }
}
