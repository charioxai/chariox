// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! This machine's device events in the notification centre. The device services watch the
//! machine's own system services (`device::events`); what they report becomes occurrences of
//! one notification source, `device`, that the owner's agents and workflows subscribe to like
//! any other, and the conditions only the person can end become Inbox notices. A machine
//! without those services has no source and costs nothing.
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use super::KernelRuntimeState;
use crate::device::{DeviceCondition, DeviceEvent, DeviceSignal, Followed};
use crate::durable_state::workflow_notifications::{
    error, NotificationOperation, NotificationOutcome, SourceAdmission,
};
use crate::error::DaemonError;
use crate::local::{
    DeviceArea, NotificationSourceKind, NotificationSourceOption, WorkflowNotificationSource,
};
use crate::session::{unix_epoch_ms, WorkflowOutputPayload};

/// Signals the watcher may be ahead of the notification store by.
const SIGNALS_QUEUED: usize = 32;
/// The one option of the source: a subscriber picks an event by its name.
const EVENT_OPTION: &str = "event";

/// The source of `owner`'s device events on the kernel `kernel_id`. Its id is the same at every
/// start, so a subscription outlives the kernel process.
fn device_source(kernel_id: &str, owner: &str) -> WorkflowNotificationSource {
    WorkflowNotificationSource {
        kind: NotificationSourceKind::Device,
        source_id: format!(
            "device_{:x}",
            Sha256::digest(serde_json::to_vec(&(kernel_id, owner)).expect("identities serialize"))
        ),
        owner_user_id: owner.into(),
        kernel_id: kernel_id.into(),
        // A grant's subscription needs a stable scope. The machine owns these events,
        // just as an installation owns its App events.
        session_id: kernel_id.into(),
        workflow_id: "device".into(),
        exit_node_id: "event".into(),
        enabled: true,
        available: true,
        name: "Device events".into(),
        exit_ordinal: 0,
        display_name: "Device events".into(),
        options: vec![NotificationSourceOption {
            name: EVENT_OPTION.into(),
            label: "Event".into(),
            kind: chariox_app_package::EventOptionType::Text,
            field: EVENT_OPTION.into(),
        }],
    }
}

/// What followers of the source read: the event in one sentence, and its name as the value of
/// the source's option.
fn occurrence(event: &DeviceEvent) -> WorkflowOutputPayload {
    let mut data = serde_json::Map::new();
    data.insert(EVENT_OPTION.into(), event.name().into());
    WorkflowOutputPayload::new(event.sentence(), Vec::new()).with_data(data)
}

impl KernelRuntimeState {
    /// Runs for as long as the kernel does on a machine with a system bus, and ends at once on
    /// a machine without one.
    pub async fn run_device_events(&self) {
        let connectivity_recovery = self
            .device_services_arc()
            .recover_pending_connectivity_revert();
        let (signals, mut reported) = mpsc::channel(SIGNALS_QUEUED);
        let calls_watch = self
            .device_services()
            .watch_telephony_health(signals.clone());
        let watch = self.device_services().watch_events(signals);
        let take = async {
            while let Some(signal) = reported.recv().await {
                if let Err(error) = self.take_device_signal(signal.clone()) {
                    // Which signal and the failure's code: a signal's own text names a
                    // Bluetooth device, which is the person's.
                    let signal = match &signal {
                        DeviceSignal::Present => "present".to_owned(),
                        DeviceSignal::Event(event) => event.name().to_owned(),
                        DeviceSignal::Condition { condition, holds } => {
                            format!("{condition:?} {holds}")
                        }
                    };
                    let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                    crate::logging::warn_with_fields(
                        "daemon.device_events",
                        "a device event did not reach the notification centre",
                        serde_json::json!({"signal": signal, "error": code}),
                    );
                }
            }
        };
        let lock_watch = self.device_services().watch_lock_state();
        let lock_cleanup = async {
            let mut lock_changes = self.device_services().subscribe_lock_changes();
            let mut was_locked = *lock_changes.borrow_and_update();
            while lock_changes.changed().await.is_ok() {
                let locked = *lock_changes.borrow_and_update();
                if locked && !was_locked {
                    self.on_device_screen_locked().await;
                }
                was_locked = locked;
            }
        };
        // The person talks, or is about to: the screen must not lock itself under the call.
        let call_hold = async {
            let calls = &self.owned.calls;
            loop {
                let seen = calls.changes().sequence();
                self.device_services().set_call_active(calls.call_open());
                calls.changes().wait_for_change_after(seen).await;
            }
        };
        let call_internet = self.follow_call_internet();

        // Asked by the watcher's charge, answered by whoever turns battery saving on.
        let mut asks = self.device_services().battery_question();
        let battery_question = async {
            while asks.changed().await.is_ok() {
                if let Err(error) = self.reconcile_battery_question() {
                    let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                    crate::logging::warn_with_fields(
                        "daemon.device_events",
                        "the battery saving question did not reach the Inbox",
                        serde_json::json!({"error": code}),
                    );
                }
            }
        };
        let quiet_playback = self.device_services().watch_quiet_playback();
        tokio::join!(
            watch,
            calls_watch,
            take,
            battery_question,
            lock_watch,
            lock_cleanup,
            call_hold,
            call_internet,
            quiet_playback,
            self.run_press_to_talk(),
            self.auto_download_better_model_loop(),
            connectivity_recovery
        );
    }

    /// While a call is open, says when its internet goes or comes back (Wi-Fi joined, mobile data back): what the
    /// person can hand to the call agent changes with it.
    async fn follow_call_internet(&self) {
        let calls = &self.owned.calls;
        loop {
            let seen = calls.changes().sequence();
            if !calls.call_open() {
                calls.changes().wait_for_change_after(seen).await;
                continue;
            }
            let device = self.device_services();
            let mut network = device.follow(Followed::Area(DeviceArea::Network));
            let mut modem = device.follow(Followed::Area(DeviceArea::Modem));
            // A client may have read the call before this watch began: a cut found first is news to it as well.
            let mut cut = false;
            loop {
                // Read before the call's state, so its end is never missed.
                let seen = calls.changes().sequence();
                if !calls.call_open() {
                    break;
                }
                let now = device.mobile_data_cut().await;
                if now != cut {
                    let regained = cut && !now;
                    cut = now;
                    calls.changes().record_change();
                    if regained {
                        crate::outbound_dial::notify_network_regained();
                    }
                }
                tokio::select! {
                    () = calls.changes().wait_for_change_after(seen) => {}
                    () = network.changed() => {}
                    () = modem.changed() => {}
                }
            }
        }
    }

    /// Puts one report of the device services where it belongs.
    pub fn take_device_signal(&self, signal: DeviceSignal) -> Result<(), DaemonError> {
        match signal {
            DeviceSignal::Present => self.ensure_device_source().map(drop),
            DeviceSignal::Event(event) => {
                #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
                if event == DeviceEvent::ConnectivityRegained {
                    crate::outbound_dial::notify_network_regained();
                }
                // Registered again with every event: the owner may have changed since the
                // start (a kernel linked to an account), and an event is rare.
                let source = self.ensure_device_source()?;
                let at = unix_epoch_ms();
                self.durable_state_store()
                    .notify(NotificationOperation::EmitKernelEvent {
                        source_id: source.source_id,
                        after: None,
                        occurrence_id: format!(
                            "device:{}:{at}:{:08x}",
                            event.name(),
                            rand::random::<u32>()
                        ),
                        output: occurrence(&event),
                        at,
                    })
                    .map(drop)
            }
            DeviceSignal::Condition { condition, holds } => {
                if condition == DeviceCondition::BatteryLow {
                    self.device_services().note_battery_low(holds);
                }
                self.reconcile_device_notice(condition, holds)
            }
        }
    }

    /// The `device` source of the kernel's owner, registered if it was not.
    fn ensure_device_source(&self) -> Result<WorkflowNotificationSource, DaemonError> {
        let source = device_source(
            &self.owned.config_projection.snapshot().daemon_id,
            &self.kernel_owner_user_id(),
        );
        match self
            .durable_state_store()
            .notify(NotificationOperation::Register(SourceAdmission {
                source,
                workflow_json: String::new(),
            }))? {
            NotificationOutcome::Source(source) => Ok(source),
            _ => Err(error("unexpected notification registration result")),
        }
    }
}
